// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The shell's actions an agent may run (UI plan part C, C0). Each one is the function the person's button calls: the dock tile's opener,
// the panel's pin, a window's minimize. Names, inputs and effects are the kernel's `shell-ui-actions.json`; the kernel checked the input
// against its schema before the call arrives, so a handler reads it as declared.
import { desktopAppsResource, noAgentsPanelFilters, ownerViewResource, placeKey, roomAppsResource, type AgentRef, type AgentsPanelChoices, type AppWindowMode, type CollaborationLevel, type DesktopApp, type ExtensionKind, type Navigator, type AgentsPanelGroup, type KernelId, type OffloadPolicy, type OutlineKernel, type OutlineProject, type OutlineRoom, type OwnerViewStatus, type PendingKernelRemoval, type RoomApp, type RoomChange, type UsageLimitAction } from "@chariox/terminal-domain"
import { visitorPermissions } from "@chariox/terminal-domain/workflows"
// Imported from its own module, not the package index: only the UI surface's chunks load the hub.
import { UiActionFailure } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-hub.js"
import { archivedRoomsResource, restoreArchivedRoom, type ArchivedRoom } from "@chariox/terminal-domain/dist/room/archived-rooms.js"
import { endOwnerViewSession } from "@chariox/terminal-domain/dist/data/owner-view-end.js"
import { setRoomAgentExtension, setRoomRemoteJobPolicy } from "@chariox/terminal-domain/dist/data/room-ui-actions.js"
import { answerRoomInteraction, changeAgentTrigger, changeVisitorAccess, decideAgentUsageLimit, revokeRoomSudo, stopRoomProcess } from "@chariox/terminal-domain/dist/data/pane-ui-actions.js"
import {
  activeDesk, activeTabForFrame, arrangeWindowTabs, closeWindowTab, focusWindow, minimizeWindow, moveWindowInTiling, openRoomView, removeDesk, removeRoomView, revealWindow, runDeskShortcut, selectRoomView, selectWindowPromptTarget, selectWindowTab, settingsSections, shortcutLabels, switchDesk, addDesk, tabArrangementOf, tabsForFrame, toggleWindowMaximized,
  type RoomCatalogView, type SettingsSection, type ShellState, type ShortcutAction, type WindowFrame, type WindowTab,
} from "@chariox/terminal-os-model"
import { assignWindowToSlot, makeArrangementDraft, resizeCustomArrangement, selectArrangement } from "@chariox/terminal-os-model/dist/desk-arrangement.js"

import type { AgentPaneCommand, AgentPaneCommandResult } from "../agent-pane-commands.js"
import { matchAppDeepLink, resolveAppDeepLinkOpen, type AppLinkDescriptor, type AppNavigationRequest } from "../app-deep-links.js"
import { enrichAppLinkDescriptors } from "../data/use-app-link-readiness.js"
import type { BrowserRestartHost } from "@chariox/terminal-domain/dist/data/settings-ui-actions.js"
import type { AgentSettingField, AgentSettingResult } from "./agent-setting-action.js"
import type { CarryControls } from "../carry-state.js"
import type { MachineAppEntry as DesktopAppEntry } from "../machine-apps.js"
import type { DockAppId } from "../dock-apps.js"
import type { MachineAppEntry } from "../machine-apps.js"
import type { WindowTarget } from "../header-shortcuts.js"
import type { LinkCarriers } from "../link-developer-tool.js"
import type { MachineCommand, MachineCommandResult } from "../machines/machine-commands.js"
import type { RoomTerminalCommand, RoomTerminalResult } from "../room-terminal-commands.js"
import type { ShellOpeners } from "../shell-openers.js"
import type { RoomPaneCommand } from "../strip-commands.js"
import type { WorkflowCommand, WorkflowCommandResult } from "../workflows/workflow-commands.js"
import type { BrowserCommand, BrowserCommandResult } from "./browser-commands.js"
import { browserUiControl, runBrowserUiAction } from "./browser-ui-actions.js"
import type { FilesEnvCommand, FilesEnvCommandResult } from "./files-env-commands.js"
import { filesEnvUiControl, runFilesEnvUiAction } from "./files-env-ui-actions.js"
import { machinesUiControl, runMachinesUiAction } from "./machines-ui-actions.js"
import type { SettingsCommand, SettingsCommandResult } from "./settings-commands.js"
import { runSettingsUiAction, settingsUiControl } from "./settings-ui-actions.js"
import { shellUiDeclarations } from "./shell-ui-catalogue.js"
import { runWorkflowUiAction, workflowUiControl } from "./workflow-ui-actions.js"

/** What the agents panel is asked to show: new filters, grouping, search or Hidden section. Applied by the panel itself, like the person's own choice. */
export type PanelChoice = { readonly choices?: (current: AgentsPanelChoices) => AgentsPanelChoices; readonly search?: string; readonly hiddenOpen?: boolean }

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
  /** Closes a window immediately, as Confirm in the multi-tab close confirmation dialog does. */
  readonly forceCloseWindow: (windowId: string) => void
  /** Opens a window in its own browser tab, as its Pop-out button does. */
  readonly popOutWindow: (deskId: string, windowId: string) => { readonly opened: true } | { readonly opened: false; readonly reason: string }
  /** Brings a window forward, in its own browser tab when it is popped out. */
  readonly focusWindow: (windowId: string) => void
  /** `keep` with an index places the tile there, as dropping a dragged tile does. */
  readonly dock: { readonly kept: readonly string[]; readonly hidden: boolean; readonly revealed: boolean; keep(id: string, index?: number): void; remove(id: string): void; toggleHidden(): void; show(visible: boolean): void }
  readonly prompt?: { readonly hidden: boolean; readonly compact: boolean; setHidden(hidden: boolean): boolean | void | Promise<boolean> }
  readonly panel: {
    readonly open: boolean
    readonly pinned: boolean
    readonly width: "compact" | "expanded"
    setOpen(open: boolean): void
    setPinned(pinned: boolean): void
    setWidth(width: "compact" | "expanded"): void
    choose(choice: PanelChoice): void
  }
  /** Runs a command on the named Room window's agent panes, as its keys do. */
  readonly roomPane: (command: RoomPaneCommand, target: WindowTarget) => void
  /** Runs a command on the named Room window's Terminal view. */
  readonly roomTerminal?: (command: RoomTerminalCommand, target: WindowTarget) => RoomTerminalResult | null
  /** Runs a command on the active agent pane of the named Room window. */
  readonly agentPane?: (command: AgentPaneCommand, target: WindowTarget) => Promise<AgentPaneCommandResult>
  /** Runs a command on the target or focused Workflow window, New Workflow canvas, or Room Workflows view. */
  readonly workflowCommand?: (command: WorkflowCommand, windowId?: string) => Promise<WorkflowCommandResult>
  /** Runs a command on mounted Machines/Kernels views and dialogs. */
  readonly machineCommand?: (command: MachineCommand) => Promise<MachineCommandResult>
  /** Runs a command on mounted Settings/Notifications/Skills/Developer views. */
  readonly settingsCommand?: (selector: string, command: SettingsCommand) => Promise<SettingsCommandResult>
  /** Runs a command on mounted Files/Environment/Vault windows (or uses `root` lazily from shell-ui-host). */
  readonly filesEnv?: (windowId: string, command: FilesEnvCommand, tabId?: string) => Promise<FilesEnvCommandResult>
  /** Runs a Browser chrome command on a mounted Browser or Room window (or uses `root` lazily from shell-ui-host). */
  readonly browserCommand?: (windowId: string, command: BrowserCommand, tabId?: string) => Promise<BrowserCommandResult>
  /** Runs an interaction browser region "Open full tab" command (or uses `root` lazily from shell-ui-host). */
  readonly browserRegionCommand?: (command: Extract<BrowserCommand, { kind: "tabShow" }>) => Promise<BrowserCommandResult>
  readonly root?: () => ParentNode
  readonly setTheme?: (themeId: string) => void
  readonly roomBrowser?: BrowserRestartHost
  readonly linkCarriers?: LinkCarriers
  /** Opens the Machines window on a waiting process row, as RoomWork's Show in Machines button does. */
  readonly openMachinesRow?: (processId: string) => void
  /** Opens a workflow run in its Room's Workflows view. */
  readonly openWorkflowRun?: (kernelId: KernelId, roomId: string, title: string, workflowId: string, runId: string) => void
  /** Opens an installed App's view in its own window, optionally navigating to a deep-link route. */
  readonly openAppView?: (kernelId: KernelId, installationId: string, name: string, windowMode?: AppWindowMode, navigation?: AppNavigationRequest, roomId?: string) => void
  /** Installed Chariox Apps across connected machines, from `desktopAppsResource`. */
  readonly desktopApps?: readonly DesktopAppEntry[]
  /** Link-enriched installed Apps (with online, shared, and account-readiness state) for `app.open_link`. */
  readonly linkApps?: readonly (AppLinkDescriptor & { readonly kernelId: KernelId })[]
  /** Controls the carried agent (toggle, collapse, maximize, return, stop). */
  readonly carry?: Pick<CarryControls, "carried" | "toggle" | "collapse" | "maximize" | "returnToPane" | "forget"> | null
  /** Page origin for collaborator invite links. */
  readonly origin?: string
  /** A Room's archive, rename or delete, as its menu does; a delete leaves at once with Undo. */
  readonly changeRoom: (kernel: OutlineKernel, room: OutlineRoom, change: RoomChange) => Promise<{ readonly changed: true } | { readonly changed: false; readonly reason: string }>
  /** A machine's archived Rooms as Settings > Archived Rooms reads them, Restore, owner view, Undo delete and pending agent deletes. */
  readonly navigator: Pick<Navigator, "watchKernelResource" | "requestKernel" | "undoRoomDelete" | "pendingRoomDeletes"> & Partial<Pick<Navigator, "dictation" | "forgetKernel" | "forgetMachine" | "listPendingKernelRemovals" | "undoKernelRemoval">> & {
    readonly prompts: Pick<Navigator["prompts"], "pendingDeletes" | "undoDelete"> & Partial<Pick<Navigator["prompts"], "hideAgent" | "deleteAgentWithUndo" | "inviteLink" | "sendQueued" | "cancelQueued" | "updateQueued" | "setAgentParent">>
    readonly workflows?: Partial<Pick<Navigator["workflows"], "setResponsible">> & {
      readonly retryRun?: (room: AgentRef, workflowId: string, endpointId: string, prompt: string | null) => Promise<void>
      readonly settleRun?: (room: AgentRef, runId: string) => Promise<void>
    }
  }
  /** Reads the shell's cached 24-hour removed-machines list when `navigator.listPendingKernelRemovals` is not provided. */
  readonly readPendingKernelRemovals?: () => readonly PendingKernelRemoval[] | null
  /** One of an agent's settings, as its settings menu sets it; a value the menu does not offer is refused with the choices. */
  readonly agentSetting: (agent: { readonly kernelId: KernelId; readonly sessionId: string; readonly agentId: string }, field: AgentSettingField, value: string) => Promise<AgentSettingResult>
  readonly overlays: { desks(): void; shortcuts(query?: string): void; apps?(query?: string): void }
  readonly topBar: { readonly fixed: boolean; toggle(): void }
  readonly headers: { readonly hidden: boolean; toggle(): void }
  /** Full screen as the bar's button sets it; `change` settles with the host or browser's own answer. */
  readonly fullscreen: { readonly active: boolean; readonly native?: boolean; change(wanted: boolean): Promise<void> }
  readonly notice: { readonly dismiss?: () => void; readonly download?: { readonly open?: () => void; readonly reveal: () => void } | undefined } | null
  readonly rebindShortcut: (action: ShortcutAction, binding: string) => { readonly rebound: true } | { readonly rebound: false; readonly reason: string }
  readonly reload: () => void
  /** Settings, at a section when one is named (with the machine Accounts shows). */
  readonly openSettings: (section?: SettingsSection, kernelId?: KernelId) => void
  readonly newRoom: () => void
  readonly newWorkflow: () => void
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

function workflowNamed(context: ShellUiContext, machine: string | undefined, room: string | undefined, workflow: string) {
  const rooms = room === undefined
    ? (machine === undefined ? context.outline : [kernelNamed(context, machine)]).flatMap(kernel => kernel.projects.flatMap(project => project.rooms.map(entry => ({ kernel, entry }))))
    : [roomNamed(context, machine, room)]
  const all = rooms.flatMap(found => found.entry.workflows.map(summary => ({ ...found, workflow: summary })))
  const byId = all.filter(found => found.workflow.id === workflow)
  const matches = byId.length > 0 ? byId : all.filter(found => same(found.workflow.name, workflow))
  if (matches.length === 1) return matches[0]!
  if (matches.length === 0) fail("workflow_not_found", `No workflow "${workflow}". Workflows: ${listed(all.map(found => found.workflow.name))}`)
  return fail("ambiguous_workflow", `Several workflows are called "${workflow}": in ${listed(matches.map(found => found.entry.room.title))}. Name the Room.`)
}

const isRoomFrame = (frame: WindowFrame) => ["room", "workflow"].includes(String(activeTabForFrame(frame).kind))

/** The window a key acts on: the named one (focused first, on its Desk, as a click on it does), else the focused one. */
function keyWindow(context: ShellUiContext, input: Input): { readonly deskId: string; readonly frame: WindowFrame; readonly prepare: (state: ShellState) => ShellState } {
  const named = text(input, "window")
  if (named !== undefined) {
    const { deskId, frame } = windowNamed(context.state, named)
    return { deskId, frame, prepare: state => focusWindow(switchDesk(state, deskId), frame.id) }
  }
  const desk = activeDesk(context.state)
  const frame = desk.windows.find(candidate => candidate.id === desk.focusedWindowId)
  return frame ? { deskId: desk.id, frame, prepare: state => state } : fail("no_focused_window", "No window is focused; name one by the id ui_state lists")
}

function tabNamed(frame: WindowFrame, wanted: string): WindowTab {
  const tabs = tabsForFrame(frame)
  const byId = tabs.filter(tab => tab.id === wanted)
  const matches = byId.length > 0 ? byId : tabs.filter(tab => same(String(tab.title ?? tab.id), wanted))
  if (matches.length === 1) return matches[0]!
  if (matches.length === 0) fail("tab_not_found", `No tab "${wanted}" in window "${frame.id}". Tabs: ${listed(tabs.map(tab => String(tab.title ?? tab.id)))}`)
  return fail("ambiguous_tab", `Several tabs in window "${frame.id}" are called "${wanted}"; name one by id`)
}

/** Where a Room command goes: the window the call named (or the focused one) and the tab it shows, never whichever window
 *  had the focus before the call. */
const targetOf = (frame: WindowFrame): WindowTarget => ({ windowId: frame.id, tabId: activeTabForFrame(frame).id })

/** Runs a Desk key on its window: the function the key itself runs (`runDeskShortcut`). */
function deskKey(context: ShellUiContext, input: Input, key: ShortcutAction, needs?: "room" | "floating"): Readonly<Record<string, unknown>> {
  const { frame, prepare } = keyWindow(context, input)
  if (needs === "room" && !isRoomFrame(frame)) fail("not_a_room_window", `Window "${frame.id}" is not a Room; ui_state lists the windows`)
  if (needs === "floating" && frame.float === undefined) fail("window_not_floating", `Window "${frame.id}" is tiled; float it first with window.float`)
  context.change(current => { const ready = prepare(current); return runDeskShortcut(ready, key) ?? ready })
  return { window: frame.id }
}

/** A Room pane key: it acts in the focused window, which must be a Room. */
function paneKey(context: ShellUiContext, command: RoomPaneCommand): Readonly<Record<string, unknown>> {
  const desk = activeDesk(context.state)
  const frame = desk.windows.find(candidate => candidate.id === desk.focusedWindowId)
  if (!frame || !isRoomFrame(frame)) fail("not_a_room_window", "The focused window is not a Room; focus one first with window.focus")
  context.roomPane(command, targetOf(frame))
  return { window: frame.id, command }
}

async function changeRoom(context: ShellUiContext, input: Input, change: RoomChange, done: string): Promise<Readonly<Record<string, unknown>>> {
  const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
  const result = await context.changeRoom(kernel, entry, change)
  if (!result.changed) fail("room_change_refused", result.reason)
  return { [done]: entry.room.title, machine: kernel.name, ...(change.kind === "delete" ? { undo: true } : {}) }
}

/** A machine's feed resource as the kernel answers now: its snapshot, or its word that the remembered copy is current. The copy this
 *  page remembers (shown inside the watch call) may be stale, so it is not the answer. No answer in 10 s fails. */
function readKernelResource<T>(context: ShellUiContext, kernel: OutlineKernel, resource: Parameters<Navigator["watchKernelResource"]>[1], what: string): Promise<T> {
  return new Promise((resolve, reject) => {
    let stop: (() => void) | null = null, done = false, inCall = true, shownInCall = 0
    const finish = (settle: () => void) => { if (done) return; done = true; clearTimeout(timer); stop?.(); settle() }
    const timer = setTimeout(() => finish(() => reject(new Error(`${kernel.name} did not ${what} within 10 seconds. Try again.`))), 10_000)
    // Inside the call the navigator shows the remembered copy first; a second show there is the feed's live copy (another view
    // already watches it, so the kernel keeps it current). Anything after the call is the kernel's own answer.
    const watching = context.navigator.watchKernelResource(kernel.id, resource as never, undefined as never, {}, value => {
      if (inCall && ++shownInCall < 2) return
      finish(() => resolve(value as T))
    })
    inCall = false
    if (done) watching(); else stop = watching
  })
}

const archivedRoomsOf = (context: ShellUiContext, kernel: OutlineKernel) =>
  readKernelResource<readonly ArchivedRoom[]>(context, kernel, archivedRoomsResource, "list its archived Rooms")

/** Ends an active owner-view screen share for an agent, as OwnerViewIndicator's End view button does. */
async function endOwnerView(context: ShellUiContext, input: Input): Promise<Readonly<Record<string, unknown>>> {
  const machine = text(input, "machine"), wanted = text(input, "agent")
  const kernels = machine === undefined ? context.outline : [kernelNamed(context, machine)]
  const lists = await Promise.all(kernels.map(kernel => readKernelResource<OwnerViewStatus>(context, kernel, ownerViewResource, "report its owner view").then(
    status => status.watchers.map(watcher => ({ kernel, watcher })),
    (error: unknown) => {
      if (machine !== undefined) fail("machine_unreachable", error instanceof Error ? error.message : String(error))
      return []
    },
  )))
  const all = lists.flat()
  const matches = wanted === undefined ? all : (() => {
    const byId = all.filter(found => found.watcher.agentId === wanted)
    return byId.length > 0 ? byId : all.filter(found => same(found.watcher.name, wanted))
  })()
  if (matches.length === 0) fail("no_owner_view", wanted ? `No active owner view for "${wanted}". Watchers: ${listed(all.map(found => found.watcher.name))}` : "No agent is currently watching this screen")
  if (matches.length > 1) fail("ambiguous_watcher", `Several agents are watching this screen: ${listed(matches.map(found => found.watcher.name))}. Name the agent.`)
  const { kernel, watcher } = matches[0]!
  const result = await endOwnerViewSession(context.navigator, kernel.id, watcher.agentId)
  if (!result.changed) fail("owner_view_end_failed", result.reason)
  return { ended: watcher.name, agent: watcher.agentId, machine: kernel.name }
}

/** An archived Room by id or name, on the named machine or on every machine that answers; Restore as Settings > Archived Rooms does. */
async function restoreRoom(context: ShellUiContext, input: Input): Promise<Readonly<Record<string, unknown>>> {
  const machine = text(input, "machine"), wanted = required(input, "room")
  const kernels = machine === undefined ? context.outline : [kernelNamed(context, machine)]
  // Without a machine, one that does not answer is left out; a named one that does not answer is the answer.
  const lists = await Promise.all(kernels.map(kernel => archivedRoomsOf(context, kernel).then(rooms => rooms.map(room => ({ kernel, room })), (error: unknown) => {
    if (machine !== undefined) fail("machine_unreachable", error instanceof Error ? error.message : String(error))
    return []
  })))
  const all = lists.flat()
  const byId = all.filter(found => found.room.id === wanted)
  const matches = byId.length > 0 ? byId : all.filter(found => same((found.room.alias ?? found.room.id), wanted))
  if (matches.length === 0) fail("room_not_found", `No archived Room "${wanted}". Archived Rooms: ${listed(all.map(found => (found.room.alias ?? found.room.id)))}`)
  if (matches.length > 1) fail("ambiguous_room", `Several archived Rooms are called "${wanted}": on ${listed(matches.map(found => found.kernel.name))}. Name the machine or the id.`)
  const { kernel, room } = matches[0]!
  const result = await restoreArchivedRoom(context.navigator, kernel.id, room.id)
  if (!result.changed) fail("room_change_refused", result.reason)
  return { restored: (room.alias ?? room.id), machine: kernel.name }
}

const agentSettingFields: readonly AgentSettingField[] = ["provider", "account", "model", "effort", "mode", "permissions", "worktree", "machine"]

async function agentSetting(context: ShellUiContext, input: Input): Promise<Readonly<Record<string, unknown>>> {
  const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
  const wanted = required(input, "agent")
  const byId = entry.agents.filter(agent => agent.id === wanted || agent.agentRef === wanted)
  const matches = byId.length > 0 ? byId : entry.agents.filter(agent => same(agent.name, wanted))
  if (matches.length === 0) fail("agent_not_found", `No agent "${wanted}" in ${entry.room.title}. Agents: ${listed(entry.agents.map(agent => agent.name))}`)
  if (matches.length > 1) fail("ambiguous_agent", `Several agents in ${entry.room.title} are called "${wanted}"; name one by id`)
  const agent = matches[0]!
  const field = agentSettingFields.find(each => each === input.field) ?? fail("invalid_input", "field is provider, account, model, effort, mode or permissions")
  const result = await context.agentSetting({ kernelId: kernel.id, sessionId: entry.room.id, agentId: agent.id }, field, required(input, "value"))
  if (!result.set) fail("invalid_value", `${agent.name}'s ${field} is one of: ${listed(result.choices)}`)
  return { agent: agent.name, room: entry.room.title, [field]: result.label, ...(result.afterTurn ? { appliesAfterTurn: true } : {}) }
}

const floatKeys: Record<string, ShortcutAction> = { left: "floatLeft", right: "floatRight", up: "floatUp", down: "floatDown", narrower: "floatNarrower", wider: "floatWider", shorter: "floatShorter", taller: "floatTaller" }
const deskKeys: Partial<Record<string, readonly [ShortcutAction, ("room" | "floating")?]>> = {
  "tab.previous": ["previousWindowTab"], "tab.next": ["nextWindowTab"],
  "tab.to_previous_window": ["moveTabToPreviousWindow"], "tab.to_next_window": ["moveTabToNextWindow"], "tab.detach": ["detachWindowTab"],
  "room.view_previous": ["previousView", "room"], "room.view_next": ["nextView", "room"], "room.view_close": ["closeView", "room"],
  "room.views_arrange": ["arrangeViews", "room"], "room.views_fullscreen": ["toggleViewsFullscreen", "room"],
}
const paneKeys: Partial<Record<string, RoomPaneCommand>> = {
  "room.pane_previous": "focusLeft", "room.pane_next": "focusRight", "room.pane_above": "focusAbove", "room.pane_below": "focusBelow",
  "room.column_width": "cycleWidth", "room.column_left": "moveLeft", "room.column_right": "moveRight", "room.stack_left": "stackLeft", "room.stack_right": "stackRight",
  "room.pane_hide": "hide", "room.agent_new": "newPane", "room.overview": "overview", "room.panes_fullscreen": "fullScreen",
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

type Value = Readonly<Record<string, unknown>>

const builtinDockApps: readonly DockAppId[] = ["desktop", "apps", "room", "machines", "workflows", "files", "vault", "terminal", "notifications", "browser", "settings", "phone", "messages", "contacts", "store"]
const builtinDockAppSet = new Set<string>(builtinDockApps)
const availableSettingsSections: readonly SettingsSection[] = [...settingsSections, "archived", "addresses"]

export interface ResolvedInstalledApp {
  readonly kernel: OutlineKernel
  readonly installationId: string
  readonly appId: string
  readonly name: string
  readonly windowMode?: AppWindowMode
}

function matchInstalledApps(candidates: readonly ResolvedInstalledApp[], query: string): readonly ResolvedInstalledApp[] {
  const trimmed = query.trim()
  const lower = trimmed.toLowerCase()
  const byInstallation = candidates.filter(app => app.installationId === trimmed)
  if (byInstallation.length > 0) return byInstallation
  const byAppId = candidates.filter(app => same(app.appId, trimmed))
  if (byAppId.length > 0) return byAppId
  const byName = candidates.filter(app => same(app.name, trimmed))
  if (byName.length > 0) return byName
  const byTail = candidates.filter(app => {
    const tail = app.appId.split(".").at(-1) ?? ""
    return tail.toLowerCase() === lower || app.name.toLowerCase().includes(lower)
  })
  return byTail
}

/** Resolves an installed Chariox App by installationId, appId, display name, or unique name/id suffix across connected machines. */
export async function resolveInstalledApp(context: ShellUiContext, appQuery: string, machine?: string): Promise<ResolvedInstalledApp> {
  const kernels = machine === undefined ? context.outline : [kernelNamed(context, machine)]
  const kernelById = new Map(kernels.map(kernel => [kernel.id, kernel]))
  let candidates: ResolvedInstalledApp[] = (context.desktopApps ?? [])
    .filter(app => kernelById.has(app.kernelId))
    .map(app => ({
      kernel: kernelById.get(app.kernelId)!,
      installationId: app.installationId,
      appId: app.appId,
      name: app.name,
      ...(app.windowMode ? { windowMode: app.windowMode } : {}),
    }))
  if (candidates.length === 0) {
    const read = await Promise.allSettled(kernels.map(async kernel => {
      const list = await readKernelResource<readonly DesktopApp[]>(
        context,
        kernel,
        desktopAppsResource,
        "list its installed Apps",
      )
      return list.map(app => ({
        kernel,
        installationId: app.installationId,
        appId: app.appId,
        name: app.name,
        ...(app.windowMode ? { windowMode: app.windowMode } : {}),
      }))
    }))
    candidates = read.flatMap(entry => entry.status === "fulfilled" ? entry.value : [])
  }
  const matches = matchInstalledApps(candidates, appQuery)
  if (matches.length === 1) return matches[0]!
  if (matches.length > 1) {
    fail("ambiguous_app", `Several installed Apps match "${appQuery}": ${listed(matches.map(app => `${app.name} on ${app.kernel.name} (${app.installationId})`))}. Name the machine or installation id.`)
  }
  fail("app_not_found", `No app "${appQuery}"${machine ? ` on ${kernels[0]!.name}` : ""}. Built-in: ${listed(builtinDockApps)}. Installed: ${listed(candidates.map(app => app.name))}.`)
}

/** Runs one action. The value tells the agent what was done; it reads the result in `ui_state`. A Room change answers once the kernel has. */
export function runShellUiAction(context: ShellUiContext, action: string, input: Input): Value | Promise<Value> {
  const desk = deskKeys[action]
  if (desk) return deskKey(context, input, desk[0], desk[1])
  const pane = paneKeys[action]
  if (pane) return paneKey(context, pane)
  switch (action) {
    case "app.open": {
      const rawApp = required(input, "app").trim()
      const lower = rawApp.toLowerCase()
      const query = text(input, "query")
      const machine = text(input, "machine")
      if (builtinDockAppSet.has(lower)) {
        const app = lower as DockAppId
        if (app === "apps" && query !== undefined && context.overlays.apps) {
          context.overlays.apps(query)
          return { opened: app, query }
        }
        if (app === "settings") {
          const kernel = machine === undefined ? undefined : kernelNamed(context, machine)
          context.openSettings(undefined, kernel?.id)
          return { opened: app, ...(kernel ? { machine: kernel.name } : {}) }
        }
        context.openers.openApp(app)
        return { opened: app, ...(query !== undefined ? { query } : {}) }
      }
      return (async () => {
        const found = await resolveInstalledApp(context, rawApp, machine)
        if (!context.openAppView) fail("app_open_unavailable", "App windows are unavailable in this shell.")
        context.openAppView(found.kernel.id, found.installationId, found.name, found.windowMode)
        return { opened: found.name, appId: found.appId, installationId: found.installationId, machine: found.kernel.name }
      })()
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
    case "app.open_link": {
      const url = required(input, "url")
      const machine = text(input, "machine")
      const roomQuery = text(input, "room")
      const preferredKernel = machine !== undefined ? kernelNamed(context, machine) : context.currentKernel
      const resolvedRoom = roomQuery !== undefined ? roomNamed(context, machine, roomQuery) : null
      const scope = {
        kernelId: resolvedRoom?.kernel.id ?? preferredKernel?.id ?? null,
        roomId: resolvedRoom?.entry.room.id ?? null,
        selectedKernelId: context.currentKernel?.id ?? null,
      }
      const kernelsById = new Map(context.outline.map(kernel => [kernel.id, kernel]))
      const candidates = context.linkApps ?? enrichAppLinkDescriptors(context.desktopApps ?? [], context.outline, true)
      const match = matchAppDeepLink(url, candidates, scope)
      if (!match) fail("app_link_not_matched", `No connected installed App on your online machines handles "${url}".`)
      const resolved = resolveAppDeepLinkOpen(candidates, match, scope)
      if (!resolved) fail("app_link_not_matched", `No connected installed App on your online machines handles "${url}".`)
      if (!context.openAppView) fail("app_open_unavailable", "App windows are unavailable in this shell.")
      context.openAppView(resolved.target.kernelId, resolved.target.installationId, resolved.target.name, match.windowMode, resolved.navigation, scope.roomId ?? undefined)
      const targetKernel = kernelsById.get(resolved.target.kernelId)
      return {
        opened: resolved.target.name,
        appId: resolved.target.appId,
        installationId: resolved.target.installationId,
        machine: targetKernel?.name ?? resolved.target.kernelId,
        route: match.route,
        params: match.params,
      }
    }
    case "room.open": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const agentId = agentOf(entry, text(input, "agent"))
      // A line is shown as a search hit is: by its sequence and its words (the kernel's schema asks for both with an agent).
      const at = typeof input.at_sequence === "number" ? { agentId: agentId ?? "", sequence: input.at_sequence, query: required(input, "text") } : undefined
      context.openers.openRoom(kernel, entry, agentId, at)
      return { opened: entry.room.title, machine: kernel.name, ...(agentId ? { agent: agentId } : {}), ...(at ? { at_sequence: at.sequence } : {}) }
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
      if (input.force === true) context.forceCloseWindow(frame.id)
      else context.closeWindow(frame.id)
      return { closed: frame.id, ...(input.force === true ? { forced: true } : {}) }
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
    case "prompt.hide": {
      const hidden = input.hidden === true
      if (!context.prompt) fail("shell_not_ready", "The prompt area is not ready yet")
      if (context.prompt.compact) fail("unavailable_on_phone", "Hiding the prompt area applies only to desktop screens; widen the window to use it")
      if (context.prompt.hidden === hidden) return { hidden }
      const settle = (actual: boolean | void) => {
        if (hidden && actual === false) {
          fail("floating_prompt_unavailable", "The prompt bar could not be hidden: this part of the page did not load. It is still on the screen.")
        }
        return { hidden: typeof actual === "boolean" ? actual : context.prompt!.hidden }
      }
      const actual = context.prompt.setHidden(hidden)
      if (actual && typeof (actual as Promise<boolean>).then === "function") {
        return (actual as Promise<boolean>).then(settle)
      }
      return settle(actual as boolean | void)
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
      const clear = input.clear === true
      const filters = clear ? noAgentsPanelFilters : filterKeys(context, input)
      const group = text(input, "group") as AgentsPanelGroup | undefined
      if (!context.panel.open) context.panel.setOpen(true)
      context.panel.choose({ choices: current => ({ ...current, filters: clear ? noAgentsPanelFilters : { ...current.filters, ...filters }, ...(group ? { group } : {}) }) })
      return { filters: { ...filters }, ...(clear ? { cleared: true } : {}), ...(group ? { group } : {}) }
    }
    case "panel.hidden": {
      const open = input.open === true
      if (!context.panel.open) context.panel.setOpen(true)
      context.panel.choose({ hiddenOpen: open })
      return { hiddenOpen: open }
    }
    case "panel.search": {
      const query = text(input, "query") ?? ""
      if (!context.panel.open) context.panel.setOpen(true)
      context.panel.choose({ search: query })
      return { query }
    }
    case "window.focus_previous": case "window.focus_next": case "desk.previous": case "desk.next": {
      const key = ({ "window.focus_previous": "previousDeskWindow", "window.focus_next": "nextDeskWindow", "desk.previous": "previousDesk", "desk.next": "nextDesk" } as const)[action]
      const next = runDeskShortcut(context.state, key) ?? context.state
      context.change(current => runDeskShortcut(current, key) ?? current)
      return action.startsWith("desk.") ? { desk: next.activeDeskId } : { focused: activeDesk(next).focusedWindowId }
    }
    case "window.float": {
      const { frame, prepare } = keyWindow(context, input)
      const floating = input.floating === true
      if ((frame.float !== undefined) !== floating) context.change(current => { const ready = prepare(current); return runDeskShortcut(ready, "toggleFloatWindow") ?? ready })
      return { window: frame.id, floating }
    }
    case "window.float_move": return deskKey(context, input, floatKeys[required(input, "direction")] ?? fail("invalid_input", "direction is left, right, up or down"), "floating")
    case "window.float_resize": return deskKey(context, input, floatKeys[required(input, "change")] ?? fail("invalid_input", "change is narrower, wider, shorter or taller"), "floating")
    case "desk.overview": {
      context.overlays.desks()
      return { shown: "desks" }
    }
    case "desk.remove": {
      const desk = required(input, "desk")
      if (!context.state.desks.some(candidate => candidate.id === desk)) fail("desk_not_found", `No Desk "${desk}"; ui_state lists them`)
      if (context.state.desks.length === 1) fail("last_desk", "The last Desk stays")
      context.change(current => removeDesk(current, desk))
      return { removed: desk }
    }
    case "room.archive": return changeRoom(context, input, { kind: "archive" }, "archived")
    case "room.restore": return restoreRoom(context, input)
    case "room.delete": return changeRoom(context, input, { kind: "delete" }, "deleted")
    case "room.rename": return changeRoom(context, input, { kind: "rename", alias: required(input, "name") }, "renamed")
    case "agent.setting": return agentSetting(context, input)
    case "workflow.open": {
      const { kernel, entry, workflow } = workflowNamed(context, text(input, "machine"), text(input, "room"), required(input, "workflow"))
      context.openers.openWorkflow(kernel, entry, workflow.id, workflow.name)
      return { opened: workflow.name, room: entry.room.title, machine: kernel.name }
    }
    case "workflow.new": {
      context.newWorkflow()
      return { started: true }
    }
    case "environment.open": {
      const { kernel, project } = projectNamed(context, text(input, "machine"), required(input, "project"))
      if (project.id === null) fail("project_has_no_environment", `"${project.name}" has no Environment`)
      context.openers.openEnvironment(kernel, { id: project.id, name: project.name })
      return { opened: project.name, machine: kernel.name }
    }
    case "bar.fixed": {
      const fixed = input.fixed === true
      if (context.topBar.fixed !== fixed) context.topBar.toggle()
      return { fixed }
    }
    case "headers.show": {
      const shown = input.shown === true
      if (context.headers.hidden === shown) context.headers.toggle()
      return { shown }
    }
    case "shortcuts.open": {
      const query = text(input, "query")
      context.overlays.shortcuts(query)
      return { shown: "shortcuts", ...(query !== undefined ? { query } : {}) }
    }
    case "settings.open": {
      const rawSection = text(input, "section")
      if (rawSection !== undefined && !availableSettingsSections.includes(rawSection as SettingsSection)) {
        fail("section_unavailable", `Settings section "${rawSection}" is not available on this screen. Available sections: ${listed(availableSettingsSections)}.`)
      }
      const section = rawSection as SettingsSection | undefined
      const machine = text(input, "machine")
      const kernel = machine === undefined ? undefined : kernelNamed(context, machine)
      context.openSettings(section, kernel?.id)
      return { opened: section ?? "settings", ...(kernel ? { machine: kernel.name } : {}) }
    }
    case "dock.reorder": {
      const app = required(input, "app")
      if (!context.dock.kept.includes(app)) fail("app_not_in_dock", `"${app}" is not in the dock; keep it first with dock.keep`)
      const index = typeof input.index === "number" ? input.index : 0
      context.dock.keep(app, index)
      return { app, index }
    }
    case "panel.group": {
      const group = required(input, "group") as AgentsPanelGroup
      if (!context.panel.open) context.panel.setOpen(true)
      context.panel.choose({ choices: current => ({ ...current, group }) })
      return { group }
    }
    case "tab.close": {
      const tabWanted = text(input, "tab")
      if (tabWanted === undefined) return deskKey(context, input, "closeWindowTab")
      const { frame, prepare } = keyWindow(context, input)
      const tab = tabNamed(frame, tabWanted)
      context.change(current => closeWindowTab(prepare(current), frame.id, tab.id))
      return { window: frame.id, closed: tab.id }
    }
    case "tab.select": {
      const { frame, prepare } = keyWindow(context, input)
      const tab = tabNamed(frame, required(input, "tab"))
      context.change(current => selectWindowTab(prepare(current), frame.id, tab.id))
      return { window: frame.id, tab: tab.id, title: String(tab.title ?? tab.id) }
    }
    case "dock.show": {
      const shown = input.shown !== false
      context.dock.show(shown)
      return { shown: context.dock.hidden ? shown : true, hidden: context.dock.hidden }
    }
    case "window.popout": {
      const { deskId, frame } = keyWindow(context, input)
      const result = context.popOutWindow(deskId, frame.id)
      if (!result.opened) fail("popout_blocked", result.reason)
      return { window: frame.id, poppedOut: true }
    }
    case "window.arrange_tabs": {
      const { frame, prepare } = keyWindow(context, input)
      const tabs = tabsForFrame(frame)
      if (tabs.length < 2) fail("not_enough_tabs", `Window "${frame.id}" has only one tab to arrange`)
      const preset = required(input, "preset")
      const tabIds = tabs.map(tab => tab.id)
      let draft = selectArrangement(makeArrangementDraft(tabArrangementOf(frame), tabIds), preset, tabIds)
      if (preset === "custom") {
        if (typeof input.left === "number") draft = resizeCustomArrangement(draft, "left", input.left, tabIds)
        if (typeof input.right === "number") draft = resizeCustomArrangement(draft, "right", input.right, tabIds)
      }
      const order = texts(input, "tabs")
      if (order && preset !== "freeform") {
        for (let index = 0; index < Math.min(order.length, draft.slots.length); index++) {
          const tab = tabNamed(frame, order[index]!)
          draft = assignWindowToSlot(draft, tab.id, index)
        }
      }
      context.change(current => arrangeWindowTabs(prepare(current), frame.id, draft))
      return { window: frame.id, preset: draft.preset, left: draft.left, right: draft.right }
    }
    case "room.new": {
      context.newRoom()
      return { started: true }
    }
    case "room.undo_delete": {
      const machine = text(input, "machine"), wanted = text(input, "room")
      const filterKernel = machine === undefined ? null : kernelNamed(context, machine).id
      const pending = context.navigator.pendingRoomDeletes.get()
      const pool = filterKernel ? pending.filter(row => row.kernelId === filterKernel) : pending
      const matches = wanted === undefined ? pool : (() => {
        const byId = pool.filter(row => row.roomId === wanted)
        return byId.length > 0 ? byId : pool.filter(row => same(row.title, wanted))
      })()
      if (matches.length === 0) fail("no_pending_delete", wanted ? `No pending delete for "${wanted}". Pending: ${listed(pool.map(row => row.title))}` : "No Room delete is in its Undo window")
      if (matches.length > 1) fail("ambiguous_room", `Several Room deletes can be undone: ${listed(matches.map(row => row.title))}. Name the Room.`)
      const row = matches[0]!
      context.navigator.undoRoomDelete(row.kernelId, row.roomId)
      return { undone: row.title, room: row.roomId }
    }
    case "shell.fullscreen": {
      const wanted = typeof input.fullscreen === "boolean" ? input.fullscreen : !context.fullscreen.active
      if (context.fullscreen.active === wanted) return { fullscreen: wanted }
      // Desktop hosts (__charioxDesktopFullscreen) and managed kiosks (AutomaticFullscreenAllowedForUrls) enter
      // full screen directly; an unmanaged web browser may still require the person's own click.
      return context.fullscreen.change(wanted).then(() => ({ fullscreen: wanted }), error => {
        if (context.fullscreen.native) {
          const detail = error instanceof Error && error.message.trim()
            ? error.message.trim()
            : wanted
              ? "The Desktop window did not enter full screen"
              : "The Desktop window did not leave full screen"
          fail("fullscreen_refused", detail)
        }
        fail("fullscreen_refused", wanted
          ? "The browser enters full screen only on the person's own click; ask them to press the full-screen button in the bar"
          : "The browser did not leave full screen; the person can press Esc")
      })
    }
    case "shell.reload": {
      context.reload()
      return { reloading: true }
    }
    case "shortcuts.rebind": {
      const shortcut = required(input, "action")
      if (!(shortcut in shortcutLabels)) fail("unknown_shortcut", `No shortcut "${shortcut}"`)
      const binding = required(input, "binding")
      const result = context.rebindShortcut(shortcut as ShortcutAction, binding)
      if (!result.rebound) fail("shortcut_refused", result.reason)
      return { action: shortcut, binding }
    }
    case "notice.dismiss": {
      if (!context.notice) fail("no_notice", "No notice is currently shown")
      context.notice.dismiss?.()
      return { dismissed: true }
    }
    case "notice.download": {
      const download = context.notice?.download
      if (!download) fail("no_download_notice", "No download notice is currently shown")
      const which = required(input, "action")
      if (which === "open") {
        if (!download.open) fail("download_open_unavailable", "This download notice has no Open action")
        download.open()
      } else {
        download.reveal()
      }
      return { action: which }
    }
    case "owner_view.end": return endOwnerView(context, input)
    case "agent.undo_delete": {
      const machine = text(input, "machine"), roomWanted = text(input, "room"), agentWanted = text(input, "agent")
      const filterKernel = machine === undefined ? null : kernelNamed(context, machine).id
      const filterRoom = roomWanted === undefined ? null : roomNamed(context, machine, roomWanted)
      const pending = context.navigator.prompts.pendingDeletes.get().filter(entry => !entry.sent)
      const scoped = pending.filter(entry => {
        if (filterKernel && entry.agent.kernelId !== filterKernel) return false
        if (filterRoom && (entry.agent.kernelId !== filterRoom.kernel.id || entry.agent.sessionId !== filterRoom.entry.room.id)) return false
        return true
      })
      const agentName = (entry: (typeof scoped)[number]) => {
        const room = context.outline.find(k => k.id === entry.agent.kernelId)?.projects.flatMap(p => p.rooms).find(r => r.room.id === entry.agent.sessionId)
        return room?.agents.find(a => a.id === entry.agent.agentId)?.name ?? entry.agent.agentId
      }
      const matches = agentWanted === undefined ? scoped : (() => {
        const byId = scoped.filter(entry => entry.agent.agentId === agentWanted)
        return byId.length > 0 ? byId : scoped.filter(entry => same(agentName(entry), agentWanted))
      })()
      if (matches.length === 0) fail("no_pending_delete", agentWanted ? `No pending delete for agent "${agentWanted}". Pending: ${listed(scoped.map(agentName))}` : "No agent delete is in its Undo window")
      if (matches.length > 1) fail("ambiguous_agent", `Several agent deletes can be undone: ${listed(matches.map(agentName))}. Name the agent.`)
      const target = matches[0]!
      context.navigator.prompts.undoDelete(target.agent)
      return { undone: agentName(target), agent: target.agent.agentId, room: target.agent.sessionId }
    }
    case "room.panel": {
      const { frame, prepare } = keyWindow(context, input)
      if (!isRoomFrame(frame)) fail("not_a_room_window", `Window "${frame.id}" is not a Room; ui_state lists the windows`)
      context.change(prepare)
      const command: RoomPaneCommand = input.collapsed === true ? "collapsePanel" : input.collapsed === false ? "expandPanel" : "togglePanel"
      context.roomPane(command, targetOf(frame))
      return { window: frame.id, command }
    }
    case "room.view_select": {
      const { frame, prepare } = keyWindow(context, input)
      if (!isRoomFrame(frame)) fail("not_a_room_window", `Window "${frame.id}" is not a Room; ui_state lists the windows`)
      const tab = activeTabForFrame(frame)
      const view = required(input, "view")
      context.change(current => selectRoomView(prepare(current), frame.id, tab.id, view))
      return { window: frame.id, view }
    }
    case "room.view_open": {
      const { frame, prepare } = keyWindow(context, input)
      if (!isRoomFrame(frame)) fail("not_a_room_window", `Window "${frame.id}" is not a Room; ui_state lists the windows`)
      const tab = activeTabForFrame(frame)
      const view = required(input, "view") as RoomCatalogView
      context.change(current => openRoomView(prepare(current), frame.id, tab.id, view))
      return { window: frame.id, opened: view }
    }
    case "room.view_remove": {
      const { frame, prepare } = keyWindow(context, input)
      if (!isRoomFrame(frame)) fail("not_a_room_window", `Window "${frame.id}" is not a Room; ui_state lists the windows`)
      const tab = activeTabForFrame(frame)
      const view = required(input, "view") as RoomCatalogView
      context.change(current => removeRoomView(prepare(current), frame.id, tab.id, view))
      return { window: frame.id, removed: view }
    }
    case "room.app_open": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const wanted = required(input, "app")
      return new Promise<Value>((resolve, reject) => {
        let stop: (() => void) | null = null, done = false, inCall = true, shownInCall = 0
        const finish = (settle: () => void) => { if (done) return; done = true; clearTimeout(timer); stop?.(); settle() }
        const timer = setTimeout(() => finish(() => reject(new UiActionFailure("machine_unreachable", `${kernel.name} did not list its Apps within 10 seconds.`))), 10_000)
        const watching = context.navigator.watchKernelResource(kernel.id, roomAppsResource as never, { roomId: entry.room.id } as never, { session_id: entry.room.id }, value => {
          if (inCall && ++shownInCall < 2) return
          const apps = value as readonly RoomApp[]
          const byId = apps.filter(app => app.installationId === wanted)
          const matches = byId.length > 0 ? byId : apps.filter(app => same(app.name, wanted))
          if (matches.length === 0) return finish(() => reject(new UiActionFailure("app_not_found", `No installed App "${wanted}" in ${entry.room.title}. Apps: ${listed(apps.map(a => a.name))}`)))
          if (matches.length > 1) return finish(() => reject(new UiActionFailure("ambiguous_app", `Several Apps are called "${wanted}"; name one by installation id`)))
          const app = matches[0]!
          if (!context.openAppView) return finish(() => reject(new UiActionFailure("app_open_unavailable", "App windows are unavailable in this shell")))
          context.openAppView(kernel.id, app.installationId, app.name)
          finish(() => resolve({ opened: app.name, installationId: app.installationId, machine: kernel.name }))
        })
        inCall = false
        if (done) watching(); else stop = watching
      })
    }
    case "room.agent_select": {
      const roomArg = text(input, "room")
      if (roomArg !== undefined) {
        const { kernel, entry } = roomNamed(context, text(input, "machine"), roomArg)
        const agentId = agentOf(entry, required(input, "agent"))!
        context.openers.openRoom(kernel, entry, agentId)
        return { room: entry.room.title, agent: agentId, machine: kernel.name }
      }
      const { frame, prepare } = keyWindow(context, input)
      if (!isRoomFrame(frame)) fail("not_a_room_window", `Window "${frame.id}" is not a Room; name a room or focus one first`)
      const tab = activeTabForFrame(frame)
      const kernel = context.outline.find(k => k.id === tab.kernel)
      const entry = kernel?.projects.flatMap(p => p.rooms).find(r => r.room.id === tab.roomId)
      const wanted = required(input, "agent")
      const agentId = entry ? agentOf(entry, wanted)! : wanted
      context.change(current => selectWindowPromptTarget(selectRoomView(prepare(current), frame.id, tab.id, "agents"), frame.id, tab.id, "promptAgentId", agentId))
      return { window: frame.id, agent: agentId }
    }
    case "room.agent_hide": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const agentId = agentOf(entry, required(input, "agent"))!
      const hidden = input.hidden === true
      if (!context.navigator.prompts.hideAgent) fail("hide_unavailable", "Hiding agents is unavailable in this shell")
      return context.navigator.prompts.hideAgent({ kernelId: kernel.id, sessionId: entry.room.id, agentId }, hidden).then(
        () => ({ room: entry.room.title, agent: agentId, hidden }),
        error => fail("hide_refused", error instanceof Error ? error.message : String(error)),
      )
    }
    case "room.agent_delete": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const agentId = agentOf(entry, required(input, "agent"))!
      if (!context.navigator.prompts.deleteAgentWithUndo) fail("delete_unavailable", "Deleting agents is unavailable in this shell")
      context.navigator.prompts.deleteAgentWithUndo({ kernelId: kernel.id, sessionId: entry.room.id, agentId })
      return { room: entry.room.title, agent: agentId, deleted: true, undo: true }
    }
    case "agent.carry": {
      const what = required(input, "action")
      if (what === "start") {
        const { frame, prepare } = keyWindow(context, input)
        if (!isRoomFrame(frame)) fail("not_a_room_window", `Window "${frame.id}" is not a Room; focus a Room first`)
        context.change(prepare)
        context.roomPane("carrySelected", targetOf(frame))
        return { window: frame.id, action: "start" }
      }
      const carry = context.carry
      if (!carry || !carry.carried) fail("no_carried_agent", "No agent is currently being carried")
      if (what === "toggle") carry.toggle()
      else if (what === "collapse") carry.collapse()
      else if (what === "maximize") carry.maximize()
      else if (what === "return") carry.returnToPane()
      else if (what === "stop") carry.forget()
      else fail("invalid_input", "action must be start, toggle, collapse, maximize, return or stop")
      return { action: what }
    }
    case "room.invite": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      if (!context.navigator.prompts.inviteLink) fail("invite_unavailable", "Collaborator invite links are unavailable in this shell")
      const level = (text(input, "level") ?? "private") as CollaborationLevel
      const hours = typeof input.expires_in_hours === "number" ? input.expires_in_hours : 24
      const origin = context.origin ?? "https://chariox.ai"
      return context.navigator.prompts.inviteLink(kernel.id, { roomId: entry.room.id, displayName: entry.room.title, level, expiresInMs: hours * 3_600_000 }, origin).then(
        link => ({ room: entry.room.title, level, expires_in_hours: hours, link }),
        error => fail("invite_failed", error instanceof Error ? error.message : String(error)),
      )
    }
    case "room.remote_jobs": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const agentId = agentOf(entry, text(input, "agent"))
      const policyArg = required(input, "policy")
      const policy: OffloadPolicy | null = policyArg === "inherit" ? null : policyArg as OffloadPolicy
      const scope = input.project === true ? { sessionId: entry.room.id, project: true as const } : agentId ? { sessionId: entry.room.id, agentId } : { sessionId: entry.room.id }
      return setRoomRemoteJobPolicy(context.navigator, kernel.id, scope, policy).then(result => {
        if (!result.changed) fail("remote_jobs_failed", result.reason)
        return { room: entry.room.title, ...(agentId ? { agent: agentId } : {}), policy: policyArg, effective: result.effective }
      })
    }
    case "room.extensions": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const wanted = required(input, "agent")
      const byId = entry.agents.filter(a => a.id === wanted || a.agentRef === wanted)
      const matches = byId.length > 0 ? byId : entry.agents.filter(a => same(a.name, wanted))
      if (matches.length === 0) fail("agent_not_found", `No agent "${wanted}" in Room "${entry.room.title}". Agents: ${listed(entry.agents.map(a => a.name))}`)
      if (matches.length > 1) fail("ambiguous_agent", `Several agents in ${entry.room.title} are called "${wanted}"; name one by id`)
      const agent = matches[0]!
      const kind = required(input, "kind") as ExtensionKind
      const name = required(input, "name")
      const granted = input.granted === true
      return setRoomAgentExtension(context.navigator, kernel.id, entry.room.id, agent.agentRef ?? agent.id, kind, name, granted).then(result => {
        if (!result.changed) fail("extension_change_failed", result.reason)
        return { room: entry.room.title, agent: agent.name, kind, name, granted }
      })
    }
    case "room.setup_step": {
      const { frame, prepare } = keyWindow(context, input)
      if (!isRoomFrame(frame)) fail("not_a_room_window", `Window "${frame.id}" is not a Room; focus a Room first`)
      const actionArg = required(input, "action")
      context.change(prepare)
      context.roomPane(actionArg === "retry" ? "retrySetup" : "dismissSetup", targetOf(frame))
      return { window: frame.id, action: actionArg }
    }
    case "room.terminal": {
      const { frame, prepare } = keyWindow(context, input)
      if (!isRoomFrame(frame)) fail("not_a_room_window", `Window "${frame.id}" is not a Room; focus a Room first`)
      const actionArg = required(input, "action")
      context.change(prepare)
      const cmd: RoomTerminalCommand = actionArg === "new" ? { kind: "new" }
        : actionArg === "retry" ? { kind: "retry" }
        : actionArg === "select" ? { kind: "select", terminal: required(input, "terminal") }
        : { kind: "close", ...(text(input, "terminal") ? { terminal: text(input, "terminal")! } : {}), ...(input.force === true ? { force: true } : {}) }
      const result = context.roomTerminal?.(cmd, targetOf(frame)) ?? null
      if (!result) fail("terminal_not_open", "The Room's Terminal view is not open; open it first with room.view_open {\"view\":\"terminal\"}")
      if (!result.done) fail(result.code, result.message)
      return { window: frame.id, action: actionArg }
    }
    case "interaction.answer": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const interactionId = required(input, "interaction"), choiceId = required(input, "choice"), reply = text(input, "reply")
      return answerRoomInteraction(context.navigator, kernel.id, entry.room.id, interactionId, choiceId, reply).then(result => {
        if (!result.ok) fail(result.code, result.reason)
        return { room: entry.room.title, ...(result.detail ?? { interaction: interactionId, choice: choiceId }) }
      })
    }
    case "room.sudo": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const entryId = required(input, "entry_id"), actionArg = required(input, "action")
      if (actionArg === "extend") fail("person_only", "Extending a sudo window requires the person.")
      return revokeRoomSudo(context.navigator, kernel.id, entryId).then(result => {
        if (!result.ok) fail(result.code, result.reason)
        return { room: entry.room.title, revoked: entryId }
      })
    }
    case "room.retry": return namedPaneCommand(context, input, { kind: "retryConnection" })
    case "agent.scroll": return namedPaneCommand(context, input, { kind: "scroll", to: required(input, "to") as "latest" | "previous_prompt" })
    case "agent.continue": return namedPaneCommand(context, input, { kind: "continueTurn" })
    case "agent.plan": return namedPaneCommand(context, input, { kind: "plan", action: required(input, "action") as "copy" | "save" | "implement" })
    case "agent.usage_limit": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const agentId = agentOf(entry, required(input, "agent"))!
      const actionArg = required(input, "action")
      let decision: UsageLimitAction
      if (actionArg === "continue_on") {
        const account = text(input, "account")
        if (!account) fail("invalid_input", "account is required when action is continue_on")
        decision = { action: "continue_on", account_profile: account }
      } else {
        decision = { action: actionArg as "resume_when_back" | "not_now" | "cancel" }
      }
      return decideAgentUsageLimit(context.navigator, kernel.id, entry.room.id, agentId, decision).then(result => {
        if (!result.ok) fail(result.code, result.reason)
        return { room: entry.room.title, agent: agentId, action: actionArg }
      })
    }
    case "agent.queue": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const agentId = agentOf(entry, required(input, "agent"))!
      const promptId = required(input, "prompt_id"), actionArg = required(input, "action")
      const ref: AgentRef = { kernelId: kernel.id, sessionId: entry.room.id, agentId }
      if (actionArg === "steer") {
        if (!context.navigator.prompts.sendQueued) fail("queue_unavailable", "Steering queued prompts is unavailable in this shell")
        return context.navigator.prompts.sendQueued(ref, promptId).then(() => ({ room: entry.room.title, agent: agentId, prompt_id: promptId, action: "steer" }), error => fail("queue_refused", error instanceof Error ? error.message : String(error)))
      }
      if (actionArg === "cancel") {
        if (!context.navigator.prompts.cancelQueued) fail("queue_unavailable", "Cancelling queued prompts is unavailable in this shell")
        return context.navigator.prompts.cancelQueued(ref, promptId).then(() => ({ room: entry.room.title, agent: agentId, prompt_id: promptId, action: "cancel" }), error => fail("queue_refused", error instanceof Error ? error.message : String(error)))
      }
      const nextText = text(input, "text")
      if (!nextText) fail("invalid_input", "text is required when action is edit")
      if (!context.navigator.prompts.updateQueued) fail("queue_unavailable", "Editing queued prompts is unavailable in this shell")
      return context.navigator.prompts.updateQueued(ref, promptId, nextText).then(() => ({ room: entry.room.title, agent: agentId, prompt_id: promptId, action: "edit" }), error => fail("queue_refused", error instanceof Error ? error.message : String(error)))
    }
    case "agent.trigger": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const triggerId = required(input, "trigger_id"), actionArg = required(input, "action") as "enable" | "disable" | "delete" | "new_key" | "allow_visitors" | "refuse_visitors"
      if (actionArg === "allow_visitors" || actionArg === "refuse_visitors") {
        const permission = visitorPermissions.find(name => name === text(input, "permission")) ?? fail("invalid_input", `permission is required when action is ${actionArg}: ${visitorPermissions.join(", ")}`)
        return changeVisitorAccess(context.navigator, kernel.id, entry.room.id, triggerId, permission, actionArg === "allow_visitors").then(result => {
          if (!result.ok) fail(result.code, result.reason)
          return { room: entry.room.title, trigger_id: triggerId, action: actionArg, permission }
        })
      }
      return changeAgentTrigger(context.navigator, kernel.id, entry.room.id, triggerId, actionArg).then(result => {
        if (!result.ok) fail(result.code, result.reason)
        return { room: entry.room.title, trigger_id: triggerId, action: actionArg }
      })
    }
    case "room.job": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const processId = required(input, "process_id"), actionArg = required(input, "action")
      if (actionArg === "show_in_machines") {
        if (!context.openMachinesRow) fail("machines_unavailable", "Opening a process in Machines is unavailable in this shell")
        context.openMachinesRow(processId)
        return { room: entry.room.title, process_id: processId, action: actionArg }
      }
      if (actionArg !== "stop") fail("invalid_input", `A process takes show_in_machines or stop, not "${actionArg}"`)
      return stopRoomProcess(context.navigator, kernel.id, entry.room.id, processId).then(result => {
        if (!result.ok) fail(result.code, result.reason)
        return { room: entry.room.title, process_id: processId, stopped: true }
      })
    }
    case "workflow.run_action": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const workflowArg = required(input, "workflow"), actionArg = required(input, "action")
      const wf = entry.workflows.find(item => item.id === workflowArg || same(item.name, workflowArg))
      const workflowId = wf?.id ?? workflowArg
      const agentId = agentOf(entry, text(input, "agent")) ?? entry.agents[0]?.id ?? fail("agent_not_found", `Room "${entry.room.title}" has no agents`)
      const ref: AgentRef = { kernelId: kernel.id, sessionId: entry.room.id, agentId }
      if (actionArg === "open") {
        const runId = text(input, "run_id")
        if (!runId) fail("invalid_input", "run_id is required when action is open")
        if (!context.openWorkflowRun) fail("workflow_open_unavailable", "Opening a workflow run is unavailable in this shell")
        context.openWorkflowRun(kernel.id, entry.room.id, entry.room.title, workflowId, runId)
        void context.navigator.workflows?.settleRun?.(ref, runId).catch(() => {})
        return { room: entry.room.title, workflow: workflowId, run_id: runId, action: "open" }
      }
      if (actionArg === "retry") {
        const endpointId = text(input, "endpoint_id")
        if (!endpointId) fail("invalid_input", "endpoint_id is required when action is retry")
        if (!context.navigator.workflows?.retryRun) fail("workflow_retry_unavailable", "Retrying a workflow run is unavailable in this shell")
        return context.navigator.workflows.retryRun(ref, workflowId, endpointId, text(input, "prompt") ?? null).then(
          () => ({ room: entry.room.title, workflow: workflowId, endpoint_id: endpointId, action: "retry" }),
          error => fail("workflow_retry_failed", error instanceof Error ? error.message : String(error)),
        )
      }
      if (!context.navigator.workflows?.setResponsible) fail("workflow_ack_unavailable", "Acknowledging a workflow notice is unavailable in this shell")
      return context.navigator.workflows.setResponsible(ref, workflowId, { kind: "person" }).then(
        () => ({ room: entry.room.title, workflow: workflowId, action: "acknowledge" }),
        error => fail("workflow_ack_failed", error instanceof Error ? error.message : String(error)),
      )
    }
    case "agent.reparent": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const agentArg = required(input, "agent")
      const agentId = entry.agents.find(candidate => candidate.id === agentArg || same(candidate.name ?? "", agentArg))?.id ?? agentArg
      const parentArg = text(input, "parent")
      const parentId = parentArg === undefined ? null : (entry.agents.find(candidate => candidate.id === parentArg || same(candidate.name ?? "", parentArg))?.id ?? parentArg)
      if (!context.navigator.prompts.setAgentParent) fail("reparent_unavailable", "Moving sub-agents is unavailable in this shell")
      return context.navigator.prompts.setAgentParent({ kernelId: kernel.id, sessionId: entry.room.id, agentId }, parentId === null ? null : { kernelId: kernel.id, sessionId: entry.room.id, agentId: parentId }).then(
        () => ({ room: entry.room.title, agent: agentId, parent: parentId }),
        error => fail("reparent_refused", error instanceof Error ? error.message : String(error)),
      )
    }
    case "agent.sub_agents": return namedPaneCommand(context, input, { kind: "subAgents", ...(typeof input.open === "boolean" ? { open: input.open } : {}) })
    case "agent.wait_cancel": {
      const all = input.all === true
      const wakeId = text(input, "wake_id"), taskId = text(input, "task_id"), startedAtMs = typeof input.started_at_ms === "number" ? input.started_at_ms : undefined
      if (!all && !wakeId && (!taskId || startedAtMs === undefined)) fail("invalid_input", "Provide all: true, wake_id, or both task_id and started_at_ms")
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      return runAgentPaneCommand(context, roomWindow(context, kernel, entry), { kind: "cancelWait", ...(all ? { all: true } : wakeId ? { wakeId } : { taskId, startedAtMs }) })
    }
    case "room.offer": return namedPaneCommand(context, input, { kind: "offer", action: required(input, "action") as "copy" | "dismiss", ...(text(input, "notice") ? { notice: text(input, "notice")! } : {}) })
    case "pane.disclosure": return namedPaneCommand(context, input, { kind: "disclosure", action: required(input, "action") as "expand" | "collapse" | "toggle", ...(text(input, "target") ? { target: text(input, "target")! } : {}) })
    case "pane.copy": return namedPaneCommand(context, input, { kind: "copy", ...(typeof input.index === "number" ? { index: input.index } : {}) })
    case "pane.image_preview": return namedPaneCommand(context, input, { kind: "imagePreview", action: required(input, "action") as "open" | "close" | "previous" | "next" | "toggle_zoom", ...(typeof input.index === "number" ? { index: input.index } : {}) })
    case "pane.find": {
      const actionArg = text(input, "action") as "open" | "close" | "next" | "previous" | undefined
      const query = text(input, "query")
      return namedPaneCommand(context, input, { kind: "find", ...(actionArg ? { action: actionArg } : {}), ...(query !== undefined ? { query } : {}) })
    }
    default:
      if (!declaredActionNames.has(action)) return fail("unknown_action", `"${action}" is not a shell action`)
      return runSliceUiAction(context, action, input)
  }
}

const declaredActionNames = new Set<string>(shellUiDeclarations.map(declaration => declaration.name))

async function runSliceUiAction(context: ShellUiContext, action: string, input: Input): Promise<Value> {
  const result = (await runWorkflowUiAction(context, action, input))
    ?? (await runMachinesUiAction(context, action, input))
    ?? (await runSettingsUiAction(context, action, input))
    ?? (await runFilesEnvUiAction(context, action, input))
    ?? (await runBrowserUiAction(context, action, input))
  if (result !== null) return result
  return fail("unknown_action", `"${action}" is not a shell action`)
}

/** A Room window an agent-pane command goes to, and how the call brings it forward first. */
type PaneWindow = { readonly target: WindowTarget; readonly prepare: (state: ShellState) => ShellState }

/** The named (else focused) window, which must be a Room. */
function namedPaneWindow(context: ShellUiContext, input: Input): PaneWindow {
  const { frame, prepare } = keyWindow(context, input)
  if (!isRoomFrame(frame)) fail("not_a_room_window", `Window "${frame.id}" is not a Room; focus a Room first`)
  return { target: targetOf(frame), prepare }
}

/** The window that shows a Room, brought forward on that Room's tab as a click on the tab does. A Room no window shows has no pane. */
function roomWindow(context: ShellUiContext, kernel: OutlineKernel, entry: OutlineRoom): PaneWindow {
  for (const desk of context.state.desks) {
    for (const frame of desk.windows) {
      const tab = tabsForFrame(frame).find(candidate => candidate.kind === "room" && candidate.kernel === kernel.id && candidate.roomId === entry.room.id)
      if (tab) return { target: { windowId: frame.id, tabId: tab.id }, prepare: state => selectWindowTab(focusWindow(switchDesk(state, desk.id), frame.id), frame.id, tab.id) }
    }
  }
  return fail("room_not_open", `No window shows ${entry.room.title}; open it with room.open, then call again`)
}

const namedPaneCommand = async (context: ShellUiContext, input: Input, command: AgentPaneCommand) => runAgentPaneCommand(context, namedPaneWindow(context, input), command)

async function runAgentPaneCommand(context: ShellUiContext, on: PaneWindow, command: AgentPaneCommand): Promise<Readonly<Record<string, unknown>>> {
  context.change(on.prepare)
  if (!context.agentPane) fail("pane_unavailable", "Agent pane actions are unavailable in this shell")
  const result = await context.agentPane(command, on.target)
  if (!result.ok) fail(result.code, result.message)
  return { window: on.target.windowId, ...(result.detail ?? { kind: command.kind }) }
}

/** The control a call acts on, for the pointer and the ring: the element the person would click for the same thing. A key that acts on
 * the focused window points at that window. */
export function shellUiControl(action: string, input: Input, focusedWindowId: string | null = null): string | null {
  const app = text(input, "app")
  if (deskKeys[action] || paneKeys[action] || action.startsWith("window.") || action.startsWith("tab.") || action === "room.panel" || action.startsWith("room.view_") || action === "room.agent_select" || action === "room.setup_step" || action === "room.terminal" || action === "room.retry" || action === "room.offer" || action === "agent.carry" || action === "agent.scroll" || action === "agent.continue" || action === "agent.plan" || action === "agent.sub_agents" || action.startsWith("pane.")) {
    const id = text(input, "window") ?? focusedWindowId
    return id ? `window:${id}` : null
  }
  switch (action) {
    case "app.open": {
      if (!app) return null
      const lower = app.trim().toLowerCase()
      return builtinDockAppSet.has(lower) ? `dock:${lower}` : `app:${app.trim()}`
    }
    case "dock.keep": case "dock.remove": case "dock.reorder": return app ? `dock:${app}` : null
    case "extensions.open_app": return app ? `app:${app.trim()}` : "dock:apps"
    case "app.open_link": return "dock:apps"
    case "dock.hide": case "dock.show": return "bar:toggle-dock"
    case "prompt.hide": return input.hidden === true ? "prompt:hide" : "prompt:show"
    case "desk.switch": case "desk.add": case "desk.previous": case "desk.next": case "desk.overview": case "desk.remove": return "bar:desk-overview"
    case "bar.fixed": return "bar:toggle-topbar"
    case "headers.show": return "bar:toggle-headers"
    case "shortcuts.open": case "shortcuts.rebind": return "bar:shortcut-help"
    case "shell.fullscreen": return "bar:toggle-fullscreen"
    case "settings.open": case "room.restore": return "dock:settings"
    case "room.new": return "dock:room"
    case "workflow.new": return "dock:workflows"
    case "panel.open": case "room.open": case "room.star": case "project.open": case "project.pin":
    case "room.archive": case "room.delete": case "room.rename": case "workflow.open": case "environment.open": case "agent.setting":
    case "room.app_open": case "room.agent_hide": case "room.agent_delete": case "room.invite": case "room.remote_jobs": case "room.extensions":
    case "interaction.answer": case "room.sudo": case "agent.usage_limit": case "agent.queue": case "agent.trigger": case "room.job": case "machine.acquire": case "workflow.run_action": case "agent.reparent": case "agent.wait_cancel": return "dock:menu"
    case "panel.pin": return "panel:pin"
    case "panel.width": return "panel:width"
    case "panel.filter": case "panel.group": case "panel.hidden": return "panel:filters"
    case "panel.search": return "panel:search"
    case "room.undo_delete": return "toast:undo-room-delete"
    case "agent.undo_delete": return "toast:undo-delete"
    case "notice.dismiss": case "notice.download": return "toast:notice"
    case "owner_view.end": return "bar:owner-view"
    default:
      return workflowUiControl(action, input, focusedWindowId)
        ?? machinesUiControl(action, input, focusedWindowId)
        ?? settingsUiControl(action, input, focusedWindowId)
        ?? filesEnvUiControl(action, input, focusedWindowId)
        ?? browserUiControl(action, input, focusedWindowId)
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

function firstElement(root: ParentNode, selectors: readonly string[]): HTMLElement | null {
  for (const selector of selectors) {
    const found = root.querySelector<HTMLElement>(selector)
    if (found) return found
  }
  return null
}

/** The element of a control id, or null when it is not on screen. */
export function controlElement(root: ParentNode, control: string): HTMLElement | null {
  const colon = control.indexOf(":")
  const kind = colon < 0 ? control : control.slice(0, colon)
  const id = colon < 0 ? "" : control.slice(colon + 1)
  const escaped = id.replace(/["\\]/g, "\\$&")
  const phoneWindow = root.querySelector('.shell[data-phone-window="true"]') !== null
  const phoneDesk = !phoneWindow && root.querySelector(".phone-bar") !== null
  if (kind === "app") {
    const exact = firstElement(root, phoneWindow
      ? [`[data-launcher-app="${escaped}"]`]
      : [`[data-desktop-app="${escaped}"]`, `[data-launcher-app="${escaped}"]`])
    if (exact) return exact
    const needle = id.trim().toLowerCase()
    if (needle && typeof root.querySelectorAll === "function") {
      const tiles = [...root.querySelectorAll<HTMLElement>(phoneWindow ? "[data-launcher-app]" : "[data-desktop-app], [data-launcher-app]")]
      const byLabel = tiles.find(el => {
        const label = (el.getAttribute("aria-label") ?? el.textContent ?? "").toLowerCase()
        return label === `open ${needle}` || label === needle || label.includes(needle)
      })
      if (byLabel) return byLabel
    }
    return firstElement(root, phoneWindow
      ? ['.phone-controls [data-action="window-switcher"]', "[data-window-start]"]
      : phoneDesk
        ? ['.phone-bar [data-action="window-switcher"]', '.phone-bar [data-action="desk-overview"]']
        : ['[data-dock-item="apps"]', '[data-dock-item="desktop"]'])
  }
  if (kind === "dock") {
    if (id === "menu") {
      return firstElement(root, phoneWindow
        ? ["[data-window-start]", "[data-dock-start]"]
        : phoneDesk
          ? ['.phone-bar [data-action="window-switcher"]', "[data-dock-start]"]
          : ["[data-dock-start]"])
    }
    return firstElement(root, phoneWindow
      ? ['.phone-controls [data-action="window-switcher"]', "[data-window-start]"]
      : phoneDesk
        ? [`[data-desktop-builtin="${escaped}"]`, `[data-launcher-builtin="${escaped}"]`, '.phone-bar [data-action="window-switcher"]', '.phone-bar [data-action="desk-overview"]']
        : [`[data-dock-item="${escaped}"]`, `[data-desktop-builtin="${escaped}"]`, `[data-launcher-builtin="${escaped}"]`, '[data-dock-item="apps"]'])
  }
  if (kind === "bar") {
    if (id === "owner-view") return root.querySelector<HTMLElement>(".owner-view-indicator button")
    if (id === "desk-overview") {
      return firstElement(root, [
        '.system-bar [data-action="desk-overview"]',
        '.phone-bar [data-action="desk-overview"]',
        '.phone-controls [data-action="window-switcher"]',
      ])
    }
    return firstElement(root, [`.system-bar [data-action="${escaped}"]`, `.phone-bar [data-action="${escaped}"]`])
  }
  const selector = kind === "window" ? `[data-window-id="${escaped}"]:not([hidden])`
    : kind === "prompt" ? (id === "hide" ? '[data-action="hide-prompt-bar"]' : id === "show" ? '[data-action="show-prompt-bar"]' : null)
    : kind === "toast" ? (id === "undo-room-delete" ? '[data-action="undo-room-delete"]' : id === "undo-delete" ? '[data-action="undo-delete"]' : ".toast")
    : kind === "phone" ? (Object.prototype.hasOwnProperty.call(PHONE_CONTROL_SELECTORS, id) ? PHONE_CONTROL_SELECTORS[id]! : null)
    : kind === "panel" ? (Object.prototype.hasOwnProperty.call(PANEL_CONTROL_SELECTORS, id) ? PANEL_CONTROL_SELECTORS[id]! : null)
    : null
  return selector ? root.querySelector<HTMLElement>(selector) : null
}
