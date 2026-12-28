// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 908 UI action handlers: Browser chrome as declared agent actions (open/show/focus/close tab, navigate, back/forward/reload, view).
// Loaded only from the lazy shell-ui-actions chunk; never imported by any eager view file.
import type { OutlineKernel } from "@chariox/terminal-domain"
import { UiActionFailure } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-hub.js"
import { activeDesk, activeTabForFrame, focusWindow, switchDesk, type ShellState, type WindowFrame, type WindowTab } from "@chariox/terminal-os-model"

import { omniboxUrl } from "../../kernel-browser/omnibox.js"
import { featureId, openProgram } from "../programs/open-program.js"
import { sendBrowserCommand, sendBrowserRegionCommand, type BrowserCommand, type BrowserCommandResult } from "./browser-commands.js"
import type { ShellUiContext } from "./shell-ui-actions.js"

type Input = Readonly<Record<string, unknown>>
type Value = Readonly<Record<string, unknown>>

/** Additional Browser context fields (supplied lazily by shell-ui-host or tests; zero first-load bytes). */
export interface BrowserContextExtras {
  readonly root?: () => ParentNode
  readonly browserCommand?: (windowId: string, command: BrowserCommand, tabId?: string) => Promise<BrowserCommandResult>
  readonly browserRegionCommand?: (command: Extract<BrowserCommand, { kind: "tabShow" }>) => Promise<BrowserCommandResult>
}

export type BrowserUiContext = ShellUiContext & BrowserContextExtras

const text = (input: Input, key: string): string | undefined => typeof input[key] === "string" ? input[key] as string : undefined
const required = (input: Input, key: string): string => text(input, key) ?? fail("invalid_input", `${key} is required`)
const indexArg = (input: Input): number | undefined => {
  if (input.index === undefined) return undefined
  if (typeof input.index !== "number" || !Number.isInteger(input.index) || input.index < 0) fail("invalid_input", "index must be a non-negative integer")
  return input.index
}
const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase()
const listed = (names: readonly string[]) => names.length === 0 ? "none" : names.map(name => `"${name}"`).join(", ")

function fail(code: string, message: string): never {
  throw new UiActionFailure(code, message)
}

const allowedSchemes = new Set(["http:", "https:", "about:"])

/** Validates and resolves a Browser navigation URL; refuses empty strings, embedded credentials, and dangerous schemes (e.g. javascript:, data:, file:). */
export function validateBrowserUrl(raw: string): { readonly ok: true; readonly url: string } | { readonly ok: false; readonly message: string } {
  const trimmed = raw.trim()
  if (!trimmed) return { ok: false, message: "url must not be empty." }
  const hasExplicitScheme = /^[a-z][a-z0-9+.-]*:/i.test(trimmed) && !/^[^\s/:]+:\d+(\/|$)/.test(trimmed)
  const candidate = hasExplicitScheme ? trimmed : omniboxUrl(trimmed)
  try {
    const parsed = new URL(candidate)
    if (!allowedSchemes.has(parsed.protocol)) {
      return { ok: false, message: `URL scheme "${parsed.protocol}" is not allowed; use http, https, or about:blank.` }
    }
    if (parsed.username || parsed.password) {
      return { ok: false, message: "URLs with embedded credentials are not allowed." }
    }
    return { ok: true, url: candidate }
  } catch {
    return { ok: false, message: "Enter a valid http, https, or about:blank URL." }
  }
}

function kernelNamed(context: ShellUiContext, machine: string | undefined): OutlineKernel {
  if (machine === undefined) return context.currentKernel ?? fail("machine_not_found", "No machine is open in this shell")
  return context.outline.find(kernel => kernel.id === machine)
    ?? context.outline.find(kernel => same(kernel.name, machine))
    ?? fail("machine_not_found", `No machine "${machine}". Machines: ${listed(context.outline.map(kernel => kernel.name))}`)
}

function windowNamed(state: ShellState, windowId: string): { readonly deskId: string; readonly frame: WindowFrame } {
  for (const desk of state.desks) {
    const frame = desk.windows.find(candidate => candidate.id === windowId)
    if (frame) return { deskId: desk.id, frame }
  }
  return fail("window_not_found", `No window "${windowId}"; ui_state lists the open windows`)
}

const isStandaloneBrowserTab = (tab: WindowTab) => tab.kind === "browser" || featureId(tab) === "browser"
const isBrowserTargetTab = (tab: WindowTab) => isStandaloneBrowserTab(tab) || tab.kind === "room"

function targetBrowserWindow(context: ShellUiContext, input: Input): { readonly frame: WindowFrame; readonly tab: WindowTab; readonly prepare: (state: ShellState) => ShellState } {
  const named = text(input, "window")
  if (named !== undefined) {
    const { deskId, frame } = windowNamed(context.state, named)
    const tab = activeTabForFrame(frame)
    if (!isBrowserTargetTab(tab)) fail("not_a_browser_window", `Window "${frame.id}" is not a Browser or Room window; focus one first or pass window`)
    return { frame, tab, prepare: state => focusWindow(switchDesk(state, deskId), frame.id) }
  }
  const desk = activeDesk(context.state)
  const focused = desk.windows.find(candidate => candidate.id === desk.focusedWindowId)
  if (focused) {
    const tab = activeTabForFrame(focused)
    if (isBrowserTargetTab(tab)) return { frame: focused, tab, prepare: state => state }
  }
  // If another window is focused (or none), target the sole open Browser window on the current Desk.
  const openBrowsers = desk.windows.filter(candidate => isStandaloneBrowserTab(activeTabForFrame(candidate)))
  if (openBrowsers.length === 1) {
    const frame = openBrowsers[0]!
    return { frame, tab: activeTabForFrame(frame), prepare: state => focusWindow(state, frame.id) }
  }
  if (!focused) fail("no_focused_window", "No Browser window is open or focused; open Browser with app.open {\"app\":\"browser\"} first")
  fail("not_a_browser_window", `Window "${focused.id}" is not a Browser or Room window; focus one first or pass window`)
}

async function dispatchBrowser(context: BrowserUiContext, frame: WindowFrame, tab: WindowTab, prepare: (state: ShellState) => ShellState, command: BrowserCommand): Promise<Value> {
  context.change(prepare)
  const result = context.browserCommand
    ? await context.browserCommand(frame.id, command, tab.id)
    : await sendBrowserCommand(context.root?.() ?? null, frame.id, command, tab.id)
  if (!result.ok) fail(result.code, result.message)
  return { window: frame.id, ...(result.detail ?? { kind: command.kind }) }
}

async function dispatchRegion(context: BrowserUiContext, command: Extract<BrowserCommand, { kind: "tabShow" }>): Promise<BrowserCommandResult> {
  return context.browserRegionCommand
    ? context.browserRegionCommand(command)
    : sendBrowserRegionCommand(context.root?.() ?? null, command)
}

let showNonce = 0
const nextShowNonce = () => Math.max(Date.now(), ++showNonce)

function closeUnpinnedPanel(context: ShellUiContext): void {
  if (context.panel?.open && !context.panel.pinned) context.panel.setOpen(false)
}

async function runTabShow(context: BrowserUiContext, input: Input): Promise<Value> {
  const windowArg = text(input, "window")
  const machineArg = text(input, "machine")
  const tabId = text(input, "tab_id")
  const region = text(input, "region")

  // Explicit interaction card region, or no tab_id at all -> invoke the card's "Open full tab" control.
  if (region !== undefined || tabId === undefined) {
    const result = await dispatchRegion(context, { kind: "tabShow", ...(tabId ? { tabId } : {}), ...(region ? { region } : {}) })
    if (result.ok) { closeUnpinnedPanel(context); return { ...(result.detail ?? { opened_full_tab: true }) } }
    if (tabId === undefined && region === undefined && result.code === "browser_region_not_open") {
      fail("invalid_input", "Provide tab_id to show a Browser tab, or open an interaction card with a browser region.")
    }
    fail(result.code, result.message)
  }

  // Explicit window target -> dispatch directly to that Browser or Room window.
  if (windowArg !== undefined) {
    const { frame, tab, prepare } = targetBrowserWindow(context, input)
    const result = await dispatchBrowser(context, frame, tab, prepare, { kind: "tabShow", tabId })
    closeUnpinnedPanel(context)
    return result
  }

  // Explicit machine target -> open/reveal that machine's Browser window on tab_id.
  if (machineArg !== undefined) {
    const kernel = kernelNamed(context, machineArg)
    closeUnpinnedPanel(context)
    context.change(current => openProgram(current, {
      programId: "browser",
      kernelId: kernel.id,
      show: { tabId, nonce: nextShowNonce() },
    }))
    return { opened: "browser", machine: kernel.name, tab_id: tabId }
  }

  // No window or machine named: if an interaction card browser region matches this tab, open full tab from it.
  const regionMatch = await dispatchRegion(context, { kind: "tabShow", tabId })
  if (regionMatch.ok) { closeUnpinnedPanel(context); return { ...(regionMatch.detail ?? { tab_id: tabId, opened_full_tab: true }) } }

  // Otherwise, if a Browser or Room window is currently focused (or a sole Browser window is open) AND has a mounted Browser view, show the tab in it.
  const desk = activeDesk(context.state)
  const focused = desk.windows.find(candidate => candidate.id === desk.focusedWindowId)
  const openBrowsers = desk.windows.filter(candidate => isStandaloneBrowserTab(activeTabForFrame(candidate)))
  const candidate = focused && isBrowserTargetTab(activeTabForFrame(focused))
    ? focused
    : openBrowsers.length === 1 ? openBrowsers[0]! : null
  if (candidate) {
    const tab = activeTabForFrame(candidate)
    const mountedResult = context.browserCommand
      ? await context.browserCommand(candidate.id, { kind: "tabShow", tabId }, tab.id)
      : await sendBrowserCommand(context.root?.() ?? null, candidate.id, { kind: "tabShow", tabId }, tab.id)
    if (mountedResult.ok) {
      closeUnpinnedPanel(context)
      context.change(current => focusWindow(current, candidate.id))
      return { window: candidate.id, ...(mountedResult.detail ?? { tab_id: tabId }) }
    }
    // If a Browser view IS mounted and answered with a real failure (e.g. tab_not_found), surface that failure.
    if (mountedResult.code !== "browser_not_open" && mountedResult.code !== "window_not_mounted") {
      fail(mountedResult.code, mountedResult.message)
    }
  }

  // No mounted Browser view yet: open/reveal the current machine's Browser window on the agent's tab.
  const kernel = kernelNamed(context, undefined)
  closeUnpinnedPanel(context)
  context.change(current => openProgram(current, {
    programId: "browser",
    kernelId: kernel.id,
    show: { tabId, nonce: nextShowNonce() },
  }))
  return { opened: "browser", machine: kernel.name, tab_id: tabId }
}

/** Runs one Row 908 Browser chrome action, or returns `null` when `action` does not belong to Browser chrome. */
export async function runBrowserUiAction(context: BrowserUiContext, action: string, input: Input): Promise<Value | null> {
  switch (action) {
    case "browser.tab_open": {
      const rawUrl = text(input, "url")
      let validatedUrl: string | undefined
      if (rawUrl !== undefined) {
        const checked = validateBrowserUrl(rawUrl)
        if (!checked.ok) fail("invalid_url", checked.message)
        validatedUrl = checked.url
      }
      const { frame, tab, prepare } = targetBrowserWindow(context, input)
      return dispatchBrowser(context, frame, tab, prepare, { kind: "tabOpen", ...(validatedUrl !== undefined ? { url: validatedUrl } : {}) })
    }
    case "browser.tab_show":
      return runTabShow(context, input)
    case "browser.tab_focus": {
      const tabId = text(input, "tab_id")
      const index = indexArg(input)
      if (tabId === undefined && index === undefined) fail("invalid_input", "Provide tab_id or index to focus a Browser tab.")
      const { frame, tab, prepare } = targetBrowserWindow(context, input)
      return dispatchBrowser(context, frame, tab, prepare, { kind: "tabFocus", ...(tabId !== undefined ? { tabId } : {}), ...(index !== undefined ? { index } : {}) })
    }
    case "browser.tab_close": {
      const tabId = text(input, "tab_id")
      const index = indexArg(input)
      const { frame, tab, prepare } = targetBrowserWindow(context, input)
      return dispatchBrowser(context, frame, tab, prepare, { kind: "tabClose", ...(tabId !== undefined ? { tabId } : {}), ...(index !== undefined ? { index } : {}) })
    }
    case "browser.navigate": {
      const rawUrl = required(input, "url")
      const checked = validateBrowserUrl(rawUrl)
      if (!checked.ok) fail("invalid_url", checked.message)
      const tabId = text(input, "tab_id")
      const { frame, tab, prepare } = targetBrowserWindow(context, input)
      return dispatchBrowser(context, frame, tab, prepare, { kind: "navigate", url: checked.url, ...(tabId !== undefined ? { tabId } : {}) })
    }
    case "browser.back": {
      const { frame, tab, prepare } = targetBrowserWindow(context, input)
      return dispatchBrowser(context, frame, tab, prepare, { kind: "back" })
    }
    case "browser.forward": {
      const { frame, tab, prepare } = targetBrowserWindow(context, input)
      return dispatchBrowser(context, frame, tab, prepare, { kind: "forward" })
    }
    case "browser.reload": {
      const { frame, tab, prepare } = targetBrowserWindow(context, input)
      return dispatchBrowser(context, frame, tab, prepare, { kind: "reload" })
    }
    case "browser.view": {
      const mode = required(input, "mode")
      if (mode !== "room" && mode !== "card") fail("invalid_input", "mode must be room or card")
      const { frame, tab, prepare } = targetBrowserWindow(context, input)
      return dispatchBrowser(context, frame, tab, prepare, { kind: "view", mode })
    }
    default:
      return null
  }
}

const browserActions = new Set([
  "browser.tab_open", "browser.tab_show", "browser.tab_focus", "browser.tab_close",
  "browser.navigate", "browser.back", "browser.forward", "browser.reload", "browser.view",
])

/** The control id for the pointer and ring when a Browser chrome action runs, or `null` when not a Browser action. */
export function browserUiControl(action: string, input: Input, focusedWindowId: string | null = null): string | null {
  if (!browserActions.has(action)) return null
  if (action === "browser.tab_show" && text(input, "machine") !== undefined && text(input, "window") === undefined) return "dock:browser"
  const id = text(input, "window") ?? focusedWindowId
  return id ? `window:${id}` : "dock:browser"
}
