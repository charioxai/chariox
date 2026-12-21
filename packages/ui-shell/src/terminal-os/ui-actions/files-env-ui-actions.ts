// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Slice S7 UI action handlers: Files, Environment and non-secret Vault controls.
// Loaded only from the lazy shell-ui-actions chunk; never imported by any view file.
import type { OutlineKernel } from "@chariox/terminal-domain"
import { UiActionFailure } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-hub.js"
import { activeDesk, activeTabForFrame, focusWindow, switchDesk, type ShellState, type WindowFrame, type WindowTab } from "@chariox/terminal-os-model"

import { featureId } from "../programs/open-program.js"
import { sendFilesEnvCommand, type FilesEnvCommand, type FilesEnvCommandResult, type FilesEnvEntryKind } from "./files-env-commands.js"
import type { ShellUiContext } from "./shell-ui-actions.js"

type Input = Readonly<Record<string, unknown>>
type Value = Readonly<Record<string, unknown>>

/** Additional S7 context fields (supplied lazily by shell-ui-host or tests; zero first-load bytes). */
export interface FilesEnvContextExtras {
  readonly root?: () => ParentNode
  readonly filesEnv?: (windowId: string, command: FilesEnvCommand, tabId?: string) => Promise<FilesEnvCommandResult>
}

export type FilesEnvUiContext = ShellUiContext & FilesEnvContextExtras

const text = (input: Input, key: string): string | undefined => typeof input[key] === "string" ? input[key] as string : undefined
const required = (input: Input, key: string): string => text(input, key) ?? fail("invalid_input", `${key} is required`)
const texts = (input: Input, key: string): readonly string[] | undefined => Array.isArray(input[key]) ? (input[key] as unknown[]).filter((each): each is string => typeof each === "string") : undefined
const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase()
const listed = (names: readonly string[]) => names.length === 0 ? "none" : names.map(name => `"${name}"`).join(", ")

function fail(code: string, message: string): never {
  throw new UiActionFailure(code, message)
}

function kernelNamed(context: ShellUiContext, machine: string): OutlineKernel {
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

function targetWindow(context: ShellUiContext, input: Input): { readonly frame: WindowFrame; readonly tab: WindowTab; readonly prepare: (state: ShellState) => ShellState } {
  const named = text(input, "window")
  if (named !== undefined) {
    const { deskId, frame } = windowNamed(context.state, named)
    return { frame, tab: activeTabForFrame(frame), prepare: state => focusWindow(switchDesk(state, deskId), frame.id) }
  }
  const desk = activeDesk(context.state)
  const frame = desk.windows.find(candidate => candidate.id === desk.focusedWindowId)
  if (!frame) fail("no_focused_window", "No window is focused; name one by the id ui_state lists")
  return { frame, tab: activeTabForFrame(frame), prepare: state => state }
}

const isFilesTab = (tab: WindowTab) => tab.kind === "files" || featureId(tab) === "files" || tab.kind === "room"
const isEnvironmentTab = (tab: WindowTab) => tab.kind === "environment"
const isVaultTab = (tab: WindowTab) => tab.kind === "vault" || featureId(tab) === "vault"

async function dispatchWindowCommand(
  context: FilesEnvUiContext,
  input: Input,
  expected: "files" | "environment" | "vault",
  command: FilesEnvCommand,
): Promise<Value> {
  const { frame, tab, prepare } = targetWindow(context, input)
  if (expected === "files" && !isFilesTab(tab)) fail("not_a_files_window", `Window "${frame.id}" is not a Files or Room window; focus one first or pass window`)
  if (expected === "environment" && !isEnvironmentTab(tab)) fail("not_an_environment_window", `Window "${frame.id}" is not an Environment window; open or focus one first`)
  if (expected === "vault" && !isVaultTab(tab)) fail("not_a_vault_window", `Window "${frame.id}" is not a Vault window; open or focus Vault first`)
  context.change(prepare)
  const result = context.filesEnv
    ? await context.filesEnv(frame.id, command, tab.id)
    : await sendFilesEnvCommand(context.root?.() ?? null, frame.id, command, tab.id)
  if (!result.ok) fail(result.code, result.message)
  return { window: frame.id, ...(result.detail ?? { kind: command.kind }) }
}

const filesViews = new Set(["finder", "editor"])
const finderModes = new Set(["columns", "list", "icons"])
const entryKinds = new Set<FilesEnvEntryKind>(["secret", "file", "mcp", "skill"])

/** Runs one S7 action, or returns `null` when `action` does not belong to Slice S7. */
export async function runFilesEnvUiAction(context: FilesEnvUiContext, action: string, input: Input): Promise<Value | null> {
  switch (action) {
    case "files.machine": {
      const kernel = kernelNamed(context, required(input, "machine"))
      const result = await dispatchWindowCommand(context, input, "files", { kind: "filesMachine", kernelId: kernel.id })
      return { ...result, machine: kernel.name }
    }
    case "files.view": {
      const view = text(input, "view")
      const mode = text(input, "mode")
      if (view === undefined && mode === undefined) fail("invalid_input", "Provide view (finder or editor) and/or mode (columns, list or icons)")
      if (view !== undefined && !filesViews.has(view)) fail("invalid_input", "view must be finder or editor")
      if (mode !== undefined && !finderModes.has(mode)) fail("invalid_input", "mode must be columns, list or icons")
      return dispatchWindowCommand(context, input, "files", {
        kind: "filesView",
        ...(view ? { view: view as "finder" | "editor" } : {}),
        ...(mode ? { mode: mode as "columns" | "list" | "icons" } : {}),
      })
    }
    case "files.navigate": {
      const path = required(input, "path")
      const open = typeof input.open === "boolean" ? input.open : undefined
      const line = typeof input.line === "number" ? input.line : undefined
      return dispatchWindowCommand(context, input, "files", {
        kind: "filesNavigate",
        path,
        ...(open !== undefined ? { open } : {}),
        ...(line !== undefined ? { line } : {}),
      })
    }
    case "files.tab": {
      const actionArg = required(input, "action")
      if (actionArg !== "select" && actionArg !== "close") fail("invalid_input", "action must be select or close")
      return dispatchWindowCommand(context, input, "files", { kind: "filesTab", action: actionArg, path: required(input, "path") })
    }
    case "files.entry": {
      const actionArg = required(input, "action")
      if (actionArg === "upload") fail("person_only", "Uploading files from this device opens the OS file picker and requires the person.")
      if (actionArg !== "open" && actionArg !== "copy" && actionArg !== "cut" && actionArg !== "paste" && actionArg !== "download" && actionArg !== "trash" && actionArg !== "undo_trash") {
        fail("invalid_input", "action must be open, copy, cut, paste, download, trash, undo_trash or upload")
      }
      const paths = texts(input, "paths")
      const folder = text(input, "folder")
      return dispatchWindowCommand(context, input, "files", {
        kind: "filesEntry",
        action: actionArg,
        ...(paths ? { paths } : {}),
        ...(folder ? { folder } : {}),
      })
    }
    case "files.conflict": {
      const choice = required(input, "choice")
      if (choice !== "replace" && choice !== "keep_both" && choice !== "skip" && choice !== "cancel") {
        fail("invalid_input", "choice must be replace, keep_both, skip or cancel")
      }
      return dispatchWindowCommand(context, input, "files", {
        kind: "filesConflict",
        choice,
        ...(typeof input.all === "boolean" ? { all: input.all } : {}),
      })
    }
    case "files.transfers": {
      const actionArg = required(input, "action")
      if (actionArg !== "open" && actionArg !== "close" && actionArg !== "toggle" && actionArg !== "cancel") {
        fail("invalid_input", "action must be open, close, toggle or cancel")
      }
      const transferId = text(input, "transfer_id")
      return dispatchWindowCommand(context, input, "files", {
        kind: "filesTransfers",
        action: actionArg,
        ...(transferId ? { transferId } : {}),
      })
    }
    case "files.viewer": {
      const mode = text(input, "mode")
      const actionArg = text(input, "action")
      if (mode === undefined && actionArg === undefined) fail("invalid_input", "Provide mode (rendered or source) and/or action (go_to_line or go_to_end)")
      if (mode !== undefined && mode !== "rendered" && mode !== "source") fail("invalid_input", "mode must be rendered or source")
      if (actionArg !== undefined && actionArg !== "go_to_line" && actionArg !== "go_to_end") fail("invalid_input", "action must be go_to_line or go_to_end")
      return dispatchWindowCommand(context, input, "files", {
        kind: "filesViewer",
        ...(mode ? { mode: mode as "rendered" | "source" } : {}),
        ...(actionArg ? { action: actionArg as "go_to_line" | "go_to_end" } : {}),
      })
    }
    case "environment.machine": {
      const kernel = kernelNamed(context, required(input, "machine"))
      const result = await dispatchWindowCommand(context, input, "environment", { kind: "envMachine", kernelId: kernel.id })
      return { ...result, machine: kernel.name }
    }
    case "environment.operation": {
      const actionArg = required(input, "action")
      if (actionArg !== "run_setup" && actionArg !== "stop" && actionArg !== "update" && actionArg !== "draft" && actionArg !== "check") {
        fail("invalid_input", "action must be run_setup, stop, update, draft or check")
      }
      return dispatchWindowCommand(context, input, "environment", { kind: "envOperation", action: actionArg })
    }
    case "environment.entry": {
      const actionArg = required(input, "action")
      if (actionArg !== "add_file" && actionArg !== "add_secret" && actionArg !== "remove" && actionArg !== "import" && actionArg !== "cancel_add") {
        fail("invalid_input", "action must be add_file, add_secret, remove, import or cancel_add")
      }
      const rawKind = text(input, "kind")
      if (rawKind !== undefined && !entryKinds.has(rawKind as FilesEnvEntryKind)) {
        fail("invalid_input", "kind must be secret, file, mcp or skill")
      }
      const entryKind = rawKind as FilesEnvEntryKind | undefined
      const name = text(input, "name")
      const vaultEntryId = text(input, "vault_entry_id")
      if (actionArg === "add_file" || actionArg === "add_secret") {
        if (!name) fail("invalid_input", `name is required when action is ${actionArg}`)
      } else if (actionArg === "remove" || actionArg === "import") {
        if (!entryKind || !name) fail("invalid_input", `kind and name are required when action is ${actionArg}`)
      }
      return dispatchWindowCommand(context, input, "environment", {
        kind: "envEntry",
        action: actionArg,
        ...(entryKind ? { entryKind } : {}),
        ...(name ? { name } : {}),
        ...(vaultEntryId ? { vaultEntryId } : {}),
      })
    }
    case "environment.proposal": {
      const proposalId = required(input, "proposal_id")
      const decision = required(input, "decision")
      if (decision !== "accept" && decision !== "dismiss") fail("invalid_input", "decision must be accept or dismiss")
      return dispatchWindowCommand(context, input, "environment", { kind: "envProposal", proposalId, accept: decision === "accept" })
    }
    case "vault.machine": {
      const kernel = kernelNamed(context, required(input, "machine"))
      const result = await dispatchWindowCommand(context, input, "vault", { kind: "vaultMachine", kernelId: kernel.id })
      return { ...result, machine: kernel.name }
    }
    default:
      return null
  }
}

const s7Actions = new Set([
  "files.machine", "files.view", "files.navigate", "files.tab", "files.entry", "files.conflict", "files.transfers", "files.viewer",
  "environment.machine", "environment.operation", "environment.entry", "environment.proposal",
  "vault.machine",
])

/** The control id for the pointer and ring when an S7 action runs, or `null` when not an S7 action. */
export function filesEnvUiControl(action: string, input: Input, focusedWindowId: string | null = null): string | null {
  if (!s7Actions.has(action)) return null
  const id = text(input, "window") ?? focusedWindowId
  return id ? `window:${id}` : null
}
