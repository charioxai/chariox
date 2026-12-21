// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The shell's actions an agent may run (UI plan part C, C0). Each one is the function the person's button calls: the dock tile's opener,
// the panel's pin, a window's minimize. Names, inputs and effects are the kernel's `shell-ui-actions.json`; the kernel checked the input
// against its schema before the call arrives, so a handler reads it as declared.
import { placeKey, type AgentsPanelChoices, type AgentsPanelGroup, type OutlineKernel, type OutlineProject, type OutlineRoom } from "@chariox/terminal-domain"
// Imported from its own module, not the package index: only the UI surface's chunks load the hub.
import { UiActionFailure } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-hub.js"
import { focusWindow, minimizeWindow, moveWindowInTiling, revealWindow, switchDesk, addDesk, toggleWindowMaximized, type ShellState, type WindowFrame } from "@chariox/terminal-os-model"

import type { DockAppId } from "../dock-apps.js"
import type { MachineAppEntry } from "../machine-apps.js"
import type { ShellOpeners } from "../shell-openers.js"

/** What the agents panel is asked to show: new filters or grouping, or a search. Applied by the panel itself, like the person's own choice. */
export type PanelChoice = { readonly choices?: (current: AgentsPanelChoices) => AgentsPanelChoices; readonly search?: string }

export interface ShellUiContext {
  readonly state: ShellState
  readonly change: (edit: (state: ShellState) => ShellState) => void
  readonly outline: readonly OutlineKernel[]
  /** The machine the dock opens apps on: an action with no machine means this one. */
  readonly currentKernel: OutlineKernel | null
  readonly openers: ShellOpeners
  /** The Apps installed on the person's machines, as the Apps launcher lists them. */
  readonly installedApps: readonly MachineAppEntry[]
  /** Opens an installed App's window or brings it forward, as its launcher tile does. */
  readonly openInstalledApp: (app: MachineAppEntry) => void
  /** Closes a window the way its close button does (a window with work in it asks first). */
  readonly closeWindow: (windowId: string) => void
  /** Brings a window forward, in its own browser tab when it is popped out. */
  readonly focusWindow: (windowId: string) => void
  readonly dock: { readonly kept: readonly string[]; readonly hidden: boolean; keep(id: string): void; remove(id: string): void; toggleHidden(): void }
  readonly panel: {
    readonly open: boolean
    readonly pinned: boolean
    readonly width: "compact" | "expanded"
    setOpen(open: boolean): void
    setPinned(pinned: boolean): void
    setWidth(width: "compact" | "expanded"): void
    choose(choice: PanelChoice): void
  }
}

type Input = Readonly<Record<string, unknown>>
const text = (input: Input, key: string): string | undefined => typeof input[key] === "string" ? input[key] as string : undefined
const required = (input: Input, key: string): string => text(input, key) ?? fail("invalid_input", `${key} is required`)
const texts = (input: Input, key: string): readonly string[] | undefined => {
  const raw = input[key]
  if (!Array.isArray(raw)) return undefined
  const out: string[] = []
  for (let i = 0; i < raw.length; i += 1) {
    const each = raw[i]
    if (typeof each === "string") out.push(each)
  }
  return out
}

function fail(code: string, message: string): never {
  throw new UiActionFailure(code, message)
}

const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase()
function listed(names: readonly string[]): string {
  if (names.length === 0) return "none"
  let out = `"${names[0]!}"`
  for (let i = 1; i < names.length; i += 1) out += `, "${names[i]!}"`
  return out
}

function kernelNamed(context: ShellUiContext, machine: string | undefined): OutlineKernel {
  if (machine === undefined) return context.currentKernel ?? fail("machine_not_found", "No machine is open in this shell")
  const outline = context.outline
  let byName: OutlineKernel | undefined
  for (let i = 0; i < outline.length; i += 1) {
    const kernel = outline[i]!
    if (kernel.id === machine) return kernel
    if (byName === undefined && same(kernel.name, machine)) byName = kernel
  }
  if (byName !== undefined) return byName
  const names: string[] = new Array(outline.length)
  for (let i = 0; i < outline.length; i += 1) names[i] = outline[i]!.name
  return fail("machine_not_found", `No machine "${machine}". Machines: ${listed(names)}`)
}

/** A Room by id or name: on the named machine, else on any machine; two Rooms of that name on different machines need the machine. */
function roomNamed(context: ShellUiContext, machine: string | undefined, room: string): { readonly kernel: OutlineKernel; readonly entry: OutlineRoom } {
  const singleKernel = machine === undefined ? null : kernelNamed(context, machine)
  const kernels = singleKernel === null ? context.outline : [singleKernel]
  const byId: Array<{ readonly kernel: OutlineKernel; readonly entry: OutlineRoom }> = []
  const byName: Array<{ readonly kernel: OutlineKernel; readonly entry: OutlineRoom }> = []
  for (let ki = 0; ki < kernels.length; ki += 1) {
    const kernel = kernels[ki]!
    const projects = kernel.projects
    for (let pi = 0; pi < projects.length; pi += 1) {
      const rooms = projects[pi]!.rooms
      for (let ri = 0; ri < rooms.length; ri += 1) {
        const entry = rooms[ri]!
        if (entry.room.id === room) {
          byId.push({ kernel, entry })
        } else if (byId.length === 0 && same(entry.room.title, room)) {
          byName.push({ kernel, entry })
        }
      }
    }
  }
  const matches = byId.length > 0 ? byId : byName
  if (matches.length === 1) return matches[0]!
  if (matches.length === 0) fail("room_not_found", `No Room "${room}"${machine ? ` on ${kernels[0]!.name}` : ""}`)
  const names: string[] = new Array(matches.length)
  for (let i = 0; i < matches.length; i += 1) names[i] = matches[i]!.kernel.name
  return fail("ambiguous_room", `Several Rooms are called "${room}": on ${listed(names)}. Name the machine.`)
}

function projectNamed(context: ShellUiContext, machine: string | undefined, project: string): { readonly kernel: OutlineKernel; readonly project: OutlineProject } {
  const singleKernel = machine === undefined ? null : kernelNamed(context, machine)
  const kernels = singleKernel === null ? context.outline : [singleKernel]
  const byId: Array<{ readonly kernel: OutlineKernel; readonly project: OutlineProject }> = []
  const byName: Array<{ readonly kernel: OutlineKernel; readonly project: OutlineProject }> = []
  for (let ki = 0; ki < kernels.length; ki += 1) {
    const kernel = kernels[ki]!
    const projects = kernel.projects
    for (let pi = 0; pi < projects.length; pi += 1) {
      const entry = projects[pi]!
      if (entry.id === project) {
        byId.push({ kernel, project: entry })
      } else if (byId.length === 0 && same(entry.name, project)) {
        byName.push({ kernel, project: entry })
      }
    }
  }
  const matches = byId.length > 0 ? byId : byName
  if (matches.length === 1) return matches[0]!
  if (matches.length === 0) fail("project_not_found", `No Project "${project}"`)
  const names: string[] = new Array(matches.length)
  for (let i = 0; i < matches.length; i += 1) names[i] = matches[i]!.kernel.name
  return fail("ambiguous_project", `Several Projects are called "${project}": on ${listed(names)}. Name the machine.`)
}

function windowNamed(state: ShellState, windowId: string): { readonly deskId: string; readonly frame: WindowFrame } {
  const desks = state.desks
  for (let di = 0; di < desks.length; di += 1) {
    const desk = desks[di]!
    const windows = desk.windows
    for (let wi = 0; wi < windows.length; wi += 1) {
      const frame = windows[wi]!
      if (frame.id === windowId) return { deskId: desk.id, frame }
    }
  }
  return fail("window_not_found", `No window "${windowId}"; ui_state lists the open windows`)
}

function agentOf(entry: OutlineRoom, agent: string | undefined): string | undefined {
  if (agent === undefined) return undefined
  const agents = entry.agents
  let byName: string | undefined
  for (let i = 0; i < agents.length; i += 1) {
    const candidate = agents[i]!
    if (candidate.id === agent) return candidate.id
    if (byName === undefined && same(candidate.name ?? "", agent)) byName = candidate.id
  }
  if (byName !== undefined) return byName
  const names: string[] = new Array(agents.length)
  for (let i = 0; i < agents.length; i += 1) names[i] = agents[i]!.name ?? agents[i]!.id
  return fail("agent_not_found", `No agent "${agent}" in Room "${entry.room.title}". Agents: ${listed(names)}`)
}

/** Panel filters name machines, Projects and Rooms by id or name; the panel keeps them by `placeKey`. */
function filterKeys(context: ShellUiContext, input: Input): Partial<AgentsPanelChoices["filters"]> {
  const rawMachines = texts(input, "machines")
  let machines: string[] | undefined
  if (rawMachines) {
    machines = new Array(rawMachines.length)
    for (let i = 0; i < rawMachines.length; i += 1) {
      machines[i] = placeKey.machine({ kernel_id: kernelNamed(context, rawMachines[i]!).id })
    }
  }
  const rawProjects = texts(input, "projects")
  let projects: string[] | undefined
  if (rawProjects) {
    projects = new Array(rawProjects.length)
    for (let i = 0; i < rawProjects.length; i += 1) {
      const found = projectNamed(context, undefined, rawProjects[i]!)
      projects[i] = placeKey.project({ kernel_id: found.kernel.id }, found.project.id ?? "")
    }
  }
  const rawRooms = texts(input, "rooms")
  let rooms: string[] | undefined
  if (rawRooms) {
    rooms = new Array(rawRooms.length)
    for (let i = 0; i < rawRooms.length; i += 1) {
      const found = roomNamed(context, undefined, rawRooms[i]!)
      rooms[i] = placeKey.room({ kernel_id: found.kernel.id, room_id: found.entry.room.id })
    }
  }
  return { ...(machines ? { machines } : {}), ...(projects ? { projects } : {}), ...(rooms ? { rooms } : {}) }
}

/** Runs one action. The value tells the agent what was done; it reads the result in `ui_state`. */
export function runShellUiAction(context: ShellUiContext, action: string, input: Input): Readonly<Record<string, unknown>> {
  switch (action) {
    case "app.open": {
      const app = required(input, "app") as DockAppId
      context.openers.openApp(app)
      return { opened: app }
    }
    case "app.open_installed": {
      const wanted = required(input, "app")
      const kernel = kernelNamed(context, text(input, "machine"))
      const apps = context.installedApps.filter(app => app.kernelId === kernel.id)
      // The most exact name wins: an installation id, then an App id, then the name the launcher shows.
      const matches = [apps.filter(app => app.installationId === wanted), apps.filter(app => same(app.appId, wanted)), apps.filter(app => same(app.name, wanted))].find(tier => tier.length > 0) ?? []
      if (matches.length === 0) fail("app_not_found", `${kernel.name} has no App "${wanted}". Installed: ${listed(apps.map(app => app.name))}`)
      if (matches.length > 1) fail("ambiguous_app", `Several Apps on ${kernel.name} match "${wanted}": installations ${listed(matches.map(app => app.installationId))}. Use one installation id.`)
      context.openInstalledApp(matches[0]!)
      return { opened: matches[0]!.name, machine: kernel.name }
    }
    case "room.open": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const agentId = agentOf(entry, text(input, "agent"))
      context.openers.openRoom(kernel, entry, agentId)
      return { opened: entry.room.title, machine: kernel.name, ...(agentId ? { agent: agentId } : {}) }
    }
    case "room.star": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const starred = input.starred === true
      if ((entry.room.pinned === true) !== starred) context.openers.toggleRoomFavorite(kernel, entry)
      return { room: entry.room.title, starred }
    }
    case "project.open": {
      const { kernel, project } = projectNamed(context, text(input, "machine"), required(input, "project"))
      context.openers.openProject(kernel, project)
      return { opened: project.name, machine: kernel.name }
    }
    case "project.pin": {
      const { kernel, project } = projectNamed(context, text(input, "machine"), required(input, "project"))
      if (project.id === null) fail("project_not_pinnable", `"${project.name}" has no Environment to pin`)
      const pinned = input.pinned === true
      if ((project.pinned === true) !== pinned) context.openers.toggleProjectPin(kernel, project)
      return { project: project.name, pinned }
    }
    case "window.focus": {
      const { deskId, frame } = windowNamed(context.state, required(input, "window"))
      context.change(current => revealWindow(switchDesk(current, deskId), frame.id))
      context.focusWindow(frame.id)
      return { focused: frame.id }
    }
    case "window.close": {
      const { frame } = windowNamed(context.state, required(input, "window"))
      context.closeWindow(frame.id)
      return { closed: frame.id }
    }
    case "window.minimize": {
      const { frame } = windowNamed(context.state, required(input, "window"))
      context.change(current => minimizeWindow(current, frame.id))
      return { minimized: frame.id }
    }
    case "window.maximize": {
      const { deskId, frame } = windowNamed(context.state, required(input, "window"))
      context.change(current => toggleWindowMaximized(switchDesk(current, deskId), frame.id))
      return { window: frame.id, maximized: frame.maximized !== true }
    }
    case "window.move": {
      const { deskId, frame } = windowNamed(context.state, required(input, "window"))
      // The tiling moves the focused window, as the shortcut does.
      context.change(current => moveWindowInTiling(focusWindow(switchDesk(current, deskId), frame.id), input.direction === "earlier" ? -1 : 1))
      return { moved: frame.id, direction: input.direction }
    }
    case "desk.switch": {
      const desk = required(input, "desk")
      let foundDesk = false
      const desks = context.state.desks
      for (let i = 0; i < desks.length; i += 1) {
        if (desks[i]!.id === desk) { foundDesk = true; break }
      }
      if (!foundDesk) fail("desk_not_found", `No Desk "${desk}"; ui_state lists them`)
      context.change(current => switchDesk(current, desk))
      return { desk }
    }
    case "desk.add": {
      context.change(current => addDesk(current))
      return { added: true }
    }
    case "dock.keep": {
      const app = required(input, "app")
      if (!context.dock.kept.includes(app)) context.dock.keep(app)
      return { kept: app }
    }
    case "dock.remove": {
      const app = required(input, "app")
      if (context.dock.kept.includes(app)) context.dock.remove(app)
      return { removed: app }
    }
    case "dock.hide": {
      const hidden = input.hidden === true
      if (context.dock.hidden !== hidden) context.dock.toggleHidden()
      return { hidden }
    }
    case "panel.open": {
      context.panel.setOpen(input.open === true)
      return { open: input.open === true }
    }
    case "panel.pin": {
      context.panel.setPinned(input.pinned === true)
      return { pinned: input.pinned === true }
    }
    case "panel.width": {
      const width = input.width === "expanded" ? "expanded" : "compact"
      if (!context.panel.open) context.panel.setOpen(true)
      context.panel.setWidth(width)
      return { width }
    }
    case "panel.filter": {
      const filters = filterKeys(context, input)
      const group = text(input, "group") as AgentsPanelGroup | undefined
      if (!context.panel.open) context.panel.setOpen(true)
      context.panel.choose({ choices: current => ({ ...current, filters: { ...current.filters, ...filters }, ...(group ? { group } : {}) }) })
      return { filters: { ...filters }, ...(group ? { group } : {}) }
    }
    case "panel.search": {
      const query = text(input, "query") ?? ""
      if (!context.panel.open) context.panel.setOpen(true)
      context.panel.choose({ search: query })
      return { query }
    }
    default:
      return fail("unknown_action", `"${action}" is not a shell action`)
  }
}

/** The control a call acts on, for the pointer and the ring: the element the person would click for the same thing. */
export function shellUiControl(action: string, input: Input): string | null {
  const app = text(input, "app")
  switch (action) {
    case "app.open": case "dock.keep": case "dock.remove": return app ? `dock:${app}` : null
    case "dock.hide": return "bar:toggle-dock"
    case "window.focus": case "window.close": case "window.minimize": case "window.maximize": case "window.move": {
      const id = text(input, "window")
      return id ? `window:${id}` : null
    }
    case "desk.switch": case "desk.add": return "bar:desk-overview"
    case "panel.open": case "room.open": case "room.star": case "project.open": case "project.pin": return "dock:menu"
    case "panel.pin": return "panel:pin"
    case "panel.width": return "panel:width"
    case "panel.filter": return "panel:filters"
    case "panel.search": return "panel:search"
    default: return null
  }
}

const PHONE_CONTROL_SELECTORS: Readonly<Record<string, string>> = {
  switcher: "[data-action=\"window-switcher\"]",
  menu: "[data-phone-window-menu]",
}

const PANEL_CONTROL_SELECTORS: Readonly<Record<string, string>> = {
  pin: "[data-action=\"pin-panel\"]",
  width: "[data-action=\"panel-width\"]",
  filters: ".agents-filters",
  search: ".agents-search",
}

/** The element of a control id, or null when it is not on screen. */
export function controlElement(root: ParentNode, control: string): HTMLElement | null {
  const colon = control.indexOf(":")
  const kind = colon < 0 ? control : control.slice(0, colon)
  const id = colon < 0 ? "" : control.slice(colon + 1)
  let selector: string | null = null
  if (kind === "dock") {
    const phoneWindow = root.querySelector(".shell[data-phone-window=\"true\"]") !== null
    selector = id === "menu"
      ? (phoneWindow ? "[data-window-start], [data-dock-start]" : "[data-dock-start]")
      : (phoneWindow ? ".phone-controls [data-action=\"window-switcher\"]" : `[data-dock-item="${id.replace(/["\\]/g, "\\$&")}"]`)
  } else if (kind === "window") {
    selector = `[data-window-id="${id.replace(/["\\]/g, "\\$&")}"]:not([hidden])`
  } else if (kind === "bar") {
    selector = id === "desk-overview"
      ? ".system-bar [data-action=\"desk-overview\"], .phone-bar [data-action=\"desk-overview\"], .phone-controls [data-action=\"window-switcher\"]"
      : `.system-bar [data-action="${id.replace(/["\\]/g, "\\$&")}"], .phone-bar [data-action="${id.replace(/["\\]/g, "\\$&")}"]`
  } else if (kind === "phone") {
    selector = Object.prototype.hasOwnProperty.call(PHONE_CONTROL_SELECTORS, id) ? PHONE_CONTROL_SELECTORS[id]! : null
  } else if (kind === "panel") {
    selector = Object.prototype.hasOwnProperty.call(PANEL_CONTROL_SELECTORS, id) ? PANEL_CONTROL_SELECTORS[id]! : null
  }
  return selector ? root.querySelector<HTMLElement>(selector) : null
}
