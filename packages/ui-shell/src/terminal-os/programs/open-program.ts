// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Programs are windows of the shell. Opening one a second time brings the open window forward instead of making another.
// Machine programs (Files, Terminal, Browser, Vault) belong to the machine they opened on and are put away / restored on chip switches.
import type { KernelId } from "@chariox/terminal-domain"
import { activeDesk, bringTabForward, openWindow, tabsForFrame, visibleDeskWindows, visibleTabsForFrame, type Desk, type ShellState, type WindowFrame, type WindowTab } from "@chariox/terminal-os-model"

/** What a Browser window tab was asked to show: either an existing kernel tab (App view) or a web URL to open in a new tab (row 1374). `nonce` tells one request from the next. It is kept on that window's own tab, so it reaches that Browser only, in whichever document shows it. */
export type ShowRequest =
  | { readonly tabId: string; readonly nonce: number }
  | { readonly url: string; readonly nonce: number }

/** The programs, with a prototype icon for each (Skills, which the prototype has no item for, takes its lightning bolt). Those without a window of their own show the prototype's placeholder; Settings opens from the account menu, not the Sidebar. */
export const programs = [
  { id: "machines", title: "Machines", icon: "bolt" },
  { id: "workflows", title: "Workflows", icon: "workflow" },
  { id: "files", title: "Files", icon: "folder" },
  { id: "vault", title: "Vault", icon: "vault" },
  { id: "terminal", title: "Terminal", icon: "code" },
  { id: "notifications", title: "Notification center", icon: "bell" },
  { id: "browser", title: "Browser", icon: "browser" },
  { id: "phone", title: "Phone", icon: "phone" },
  { id: "messages", title: "Messages", icon: "messages" },
  { id: "contacts", title: "Contacts", icon: "people" },
  { id: "store", title: "Store", icon: "store" },
  { id: "assistants", title: "Assistants", icon: "agent" },
  { id: "settings", title: "Settings", icon: "settings" },
] as const

export type ProgramId = (typeof programs)[number]["id"]

export interface ProgramLaunch {
  readonly programId: ProgramId
  /** The machine Files opens on; null for every other program: a machine program follows the selected machine. */
  readonly kernelId: KernelId | null
  /** A Browser window opened or brought forward by this launch shows this kernel tab. */
  readonly show?: ShowRequest
  readonly threadId?: string
  readonly peer?: string
  readonly dialNumber?: string
  readonly importPath?: string
  readonly phoneTab?: "keypad" | "recents" | "contacts"
  /** The call whose page Recents opens. */
  readonly phoneCallId?: string
  readonly assistantKey?: string
  readonly unlockVault?: boolean
  /** The press named `kernelId`: a Settings window already open moves to that machine. */
  readonly showKernel?: boolean
}

/** The program a window tab shows, or null for a tab that is not a feature. */
export const featureId = (tab: WindowTab): string | null => (tab.kind === "feature" && typeof tab.feature === "object" && tab.feature !== null ? String((tab.feature as { id?: unknown }).id ?? "") : null)

export function programTab(launch: ProgramLaunch): WindowTab {
  const program = programs.find(candidate => candidate.id === launch.programId)?.title ?? launch.programId
  return { id: "", title: program, kind: "feature", feature: { id: launch.programId }, ...(launch.kernelId ? { kernel: launch.kernelId } : {}) }
}

/** Structurally shares untouched Desks, sibling WindowFrames, and sibling tabs (0 structuredClone calls). */
function updateTabInDesk(
  state: ShellState,
  deskIndex: number,
  windowId: string,
  tabId: string,
  update: (tab: WindowTab) => WindowTab,
): ShellState {
  const desk = state.desks[deskIndex]
  if (!desk) return state
  const frameIndex = desk.windows.findIndex(candidate => candidate.id === windowId)
  if (frameIndex === -1) return state
  const frame = desk.windows[frameIndex]!
  let nextFrame: WindowFrame
  if (frame.tabs) {
    const tabIndex = frame.tabs.findIndex(candidate => candidate.id === tabId)
    if (tabIndex === -1) return state
    const currentTab = frame.tabs[tabIndex]!
    const nextTab = update(currentTab)
    if (nextTab === currentTab) return state
    const tabs = [...frame.tabs]
    tabs[tabIndex] = nextTab
    nextFrame = { ...frame, tabs }
  } else {
    if (frame.id !== tabId) return state
    const nextTab = update(frame)
    if (nextTab === frame) return state
    nextFrame = nextTab
  }
  const windows = [...desk.windows]
  windows[frameIndex] = nextFrame
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[deskIndex] = { ...desk, windows }
  return { ...state, desks }
}

function updateFocusedTab(state: ShellState, update: (tab: WindowTab) => WindowTab): ShellState {
  const activeIndex = state.desks.findIndex(desk => desk.id === state.activeDeskId)
  if (activeIndex === -1) return state
  const desk = state.desks[activeIndex]!
  const frame = desk.windows.find(candidate => candidate.id === desk.focusedWindowId)
  if (!frame) return state
  const tabId = frame.tabs
    ? (frame.tabs.find(tab => tab.id === frame.activeTabId)?.id ?? frame.tabs[0]?.id)
    : frame.id
  if (!tabId) return state
  return updateTabInDesk(state, activeIndex, frame.id, tabId, update)
}

export function openProgram(state: ShellState, launch: ProgramLaunch): ShellState {
  const opened = openProgramWindow(state, launch)
  if (launch.show) return withBrowserShow(opened, launch.show)
  if (launch.programId === "messages" && (launch.threadId || launch.peer)) {
    return updateFocusedTab(opened, tab => ({
      ...tab,
      ...(launch.kernelId ? { kernel: launch.kernelId } : {}),
      feature: {
        ...(tab.feature as object),
        id: "messages",
        ...(launch.threadId ? { threadId: launch.threadId } : {}),
        ...(launch.peer ? { peer: launch.peer } : {}),
      },
    }))
  }
  if (launch.programId === "phone" && launch.dialNumber) {
    return updateFocusedTab(opened, tab => ({
      ...tab,
      ...(launch.kernelId ? { kernel: launch.kernelId } : {}),
      feature: { ...(tab.feature as object), id: "phone", dialNumber: launch.dialNumber },
    }))
  }
  if (launch.programId === "contacts" && launch.importPath) {
    return updateFocusedTab(opened, tab => ({
      ...tab,
      ...(launch.kernelId ? { kernel: launch.kernelId } : {}),
      feature: { ...(tab.feature as object), id: "contacts", importPath: launch.importPath },
    }))
  }
  if (launch.programId === "phone" && launch.phoneTab) {
    return updateFocusedTab(opened, tab => ({
      ...tab,
      ...(launch.kernelId ? { kernel: launch.kernelId } : {}),
      feature: { ...(tab.feature as object), id: "phone", phoneTab: launch.phoneTab, phoneTabNonce: (phoneTabRequest(tab)?.nonce ?? 0) + 1, phoneCallId: launch.phoneCallId ?? null },
    }))
  }
  if (launch.programId === "assistants" && launch.assistantKey) {
    return updateFocusedTab(opened, tab => ({
      ...tab,
      feature: { ...(tab.feature as object), id: "assistants", assistantKey: launch.assistantKey },
    }))
  }
  if (launch.programId === "settings" && launch.showKernel && launch.kernelId) {
    const kernel = launch.kernelId
    return updateFocusedTab(opened, tab => tab.kernel === kernel ? tab : { ...tab, kernel })
  }
  if (launch.programId !== "vault" || !launch.unlockVault) return opened
  return updateFocusedTab(opened, tab => ({
    ...tab,
    feature: { id: "vault", unlockRequest: vaultUnlockRequest(tab) + 1 },
  }))
}

function openProgramWindow(state: ShellState, launch: ProgramLaunch): ShellState {
  const desk = activeDesk(state)
  const existing = visibleDeskWindows(desk).flatMap(frame =>
    visibleTabsForFrame(frame, desk.activeMachineId)
      .filter(tab => featureId(tab) === launch.programId && (launch.programId === "settings" || launch.kernelId === null || tab.kernel === launch.kernelId))
      .map(tab => ({ windowId: frame.id, tabId: tab.id })),
  )[0]
  if (!existing) return openWindow(state, programTab(launch))
  return bringTabForward(state, existing.windowId, existing.tabId)
}

function withBrowserShow(state: ShellState, show: ShowRequest): ShellState {
  return updateFocusedTab(state, tab => ({ ...tab, feature: { ...(tab.feature as object), show } }))
}

/** What a Browser window tab was asked to show. */
export function browserShow(tab: WindowTab): ShowRequest | null {
  const show = tab.kind === "feature" && typeof tab.feature === "object" && tab.feature !== null ? (tab.feature as { show?: Partial<{ tabId: unknown; url: unknown; nonce: unknown }> }).show : undefined
  if (typeof show?.nonce !== "number") return null
  if (typeof show.tabId === "string") return { tabId: show.tabId, nonce: show.nonce }
  if (typeof show.url === "string") return { url: show.url, nonce: show.nonce }
  return null
}

/** The Browser window handled its request: only that request is removed, a newer one stays. */
export function clearBrowserShow(state: ShellState, windowId: string, tabId: string, nonce: number): ShellState {
  const deskIndex = state.desks.findIndex(desk => desk.windows.some(candidate => candidate.id === windowId))
  if (deskIndex === -1) return state
  const existingFrame = state.desks[deskIndex]!.windows.find(candidate => candidate.id === windowId)!
  const existingTab = tabsForFrame(existingFrame).find(candidate => candidate.id === tabId)
  if (!existingTab || browserShow(existingTab)?.nonce !== nonce) return state
  return updateTabInDesk(state, deskIndex, windowId, tabId, tab => {
    const { show: _handled, ...feature } = tab.feature as { show?: unknown }
    return { ...tab, feature }
  })
}

/** The Messages thread id a tab was asked to open directly, if any. */
export function messagesThread(tab: WindowTab): string | null {
  if (featureId(tab) !== "messages") return null
  const threadId = (tab.feature as { threadId?: unknown }).threadId
  return typeof threadId === "string" && threadId.length > 0 ? threadId : null
}

/** The recipient phone number a Messages tab was asked to compose to, if any. */
export function messagesPeer(tab: WindowTab): string | null {
  if (featureId(tab) !== "messages") return null
  const peer = (tab.feature as { peer?: unknown }).peer
  return typeof peer === "string" && peer.length > 0 ? peer : null
}

/** The phone number a Phone tab was asked to open with, if any. */
export function phoneDialNumber(tab: WindowTab): string | null {
  if (featureId(tab) !== "phone") return null
  const dialNumber = (tab.feature as { dialNumber?: unknown }).dialNumber
  return typeof dialNumber === "string" && dialNumber.length > 0 ? dialNumber : null
}

/** The `.vcf` file path a Contacts tab was asked to preview for import, if any. */
export function contactsImportPath(tab: WindowTab): string | null {
  if (featureId(tab) !== "contacts") return null
  const importPath = (tab.feature as { importPath?: unknown }).importPath
  return typeof importPath === "string" && importPath.length > 0 ? importPath : null
}

/** The Phone tab a tab was asked to open directly, if any. */
export function phoneTab(tab: WindowTab): "keypad" | "recents" | "contacts" | null {
  if (featureId(tab) !== "phone") return null
  const next = (tab.feature as { phoneTab?: unknown }).phoneTab
  return next === "keypad" || next === "recents" || next === "contacts" ? next : null
}

/** Monotonic navigation request for an explicit Phone tab launch (e.g. missed-call notification tap). */
export function phoneTabRequest(tab: WindowTab): { tab: "keypad" | "recents" | "contacts"; nonce: number; callId?: string } | null {
  const next = phoneTab(tab)
  if (!next) return null
  const { phoneTabNonce: nonce, phoneCallId: callId } = tab.feature as { phoneTabNonce?: unknown; phoneCallId?: unknown }
  return { tab: next, nonce: typeof nonce === "number" ? nonce : 0, ...typeof callId === "string" && callId ? { callId } : {} }
}

/** The assistant currently focused in the single Assistants window tab, if any. */
export function selectedAssistantKey(tab: WindowTab): string | null {
  if (featureId(tab) !== "assistants") return null
  const key = (tab.feature as { assistantKey?: unknown }).assistantKey
  return typeof key === "string" && key.length > 0 ? key : null
}

/** A deliberate unlock reopens the popup on the action's kernel, even in an existing Vault window. */
export function vaultUnlockRequest(tab: WindowTab): number {
  if (featureId(tab) !== "vault") return 0
  const request = (tab.feature as { unlockRequest?: unknown }).unlockRequest
  return typeof request === "number" ? request : 0
}
