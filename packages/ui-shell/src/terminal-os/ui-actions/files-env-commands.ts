// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Commands for Files, Environment and non-secret Vault window controls (Slice S7 UI actions).
// Each command runs the window's or component's own real React/model handler; no synthetic clicks.
import { useEffect, type RefObject } from "react"
import type { KernelId } from "@chariox/terminal-domain"

export type FilesEnvEntryKind = "secret" | "file" | "mcp" | "skill"

export type FilesEnvCommand =
  | { readonly kind: "filesMachine"; readonly kernelId: KernelId }
  | { readonly kind: "filesView"; readonly view?: "finder" | "editor"; readonly mode?: "columns" | "list" | "icons" }
  | { readonly kind: "filesNavigate"; readonly path: string; readonly open?: boolean; readonly line?: number }
  | { readonly kind: "filesTab"; readonly action: "select" | "close"; readonly path: string }
  | { readonly kind: "filesEntry"; readonly action: "open" | "copy" | "cut" | "paste" | "download" | "trash" | "undo_trash"; readonly paths?: readonly string[]; readonly folder?: string }
  | { readonly kind: "filesConflict"; readonly choice: "replace" | "keep_both" | "skip" | "cancel"; readonly all?: boolean }
  | { readonly kind: "filesTransfers"; readonly action: "open" | "close" | "toggle" | "cancel"; readonly transferId?: string }
  | { readonly kind: "filesViewer"; readonly mode?: "rendered" | "source"; readonly action?: "go_to_line" | "go_to_end" }
  | { readonly kind: "envMachine"; readonly kernelId: KernelId }
  | { readonly kind: "envOperation"; readonly action: "run_setup" | "stop" | "update" | "draft" | "check" }
  | { readonly kind: "envEntry"; readonly action: "add_file" | "add_secret" | "remove" | "import" | "cancel_add"; readonly entryKind?: FilesEnvEntryKind; readonly name?: string; readonly vaultEntryId?: string }
  | { readonly kind: "envProposal"; readonly proposalId: string; readonly accept: boolean }
  | { readonly kind: "vaultMachine"; readonly kernelId: KernelId }

export interface FilesEnvCommandEnvelope {
  readonly command: FilesEnvCommand
  handled: boolean
  code?: string
  message?: string
  detail?: Readonly<Record<string, unknown>>
  pending?: Promise<void>
}

export type FilesEnvCommandResult =
  | { readonly ok: true; readonly detail?: Readonly<Record<string, unknown>> }
  | { readonly ok: false; readonly code: string; readonly message: string }

const eventName = "files-env-command"

function hostSelectorFor(command: FilesEnvCommand): string {
  if (command.kind.startsWith("files")) return "[data-files-window]"
  if (command.kind.startsWith("env")) return "[data-environment-window]"
  return "[data-vault-kernel-picker]"
}

function missingHostResult(command: FilesEnvCommand): FilesEnvCommandResult {
  if (command.kind.startsWith("files")) return { ok: false, code: "files_not_open", message: "No Files view is mounted in that window; open Files first." }
  if (command.kind.startsWith("env")) return { ok: false, code: "environment_not_open", message: "No Environment view is mounted in that window; open an Environment first." }
  return { ok: false, code: "vault_not_open", message: "No Vault window machine selector is mounted in that window; open Vault first." }
}

function findHost(scope: ParentNode | null, selector: string): HTMLElement | null {
  if (!scope) return null
  if ("matches" in scope && typeof (scope as Element).matches === "function" && (scope as Element).matches(selector)) return scope as HTMLElement
  return scope.querySelector<HTMLElement>(selector)
}

/** Dispatches an S7 command directly to a Files, Environment or Vault host inside `scope`. */
export async function sendFilesEnvCommandToScope(scope: ParentNode | null, command: FilesEnvCommand): Promise<FilesEnvCommandResult> {
  const host = findHost(scope, hostSelectorFor(command))
  if (!host) return missingHostResult(command)
  const detail: FilesEnvCommandEnvelope = { command, handled: false }
  const EventCtor = host.ownerDocument.defaultView?.CustomEvent ?? CustomEvent
  host.dispatchEvent(new EventCtor<FilesEnvCommandEnvelope>(eventName, { detail }))
  if (detail.pending) await detail.pending
  if (!detail.handled) return { ok: false, code: detail.code ?? "not_applicable", message: detail.message ?? `No active control in that window handles ${command.kind}.` }
  if (detail.code) return { ok: false, code: detail.code, message: detail.message ?? detail.code }
  return { ok: true, ...(detail.detail ? { detail: detail.detail } : {}) }
}

/** Dispatches an S7 command to the window identified by `windowId` (and optional `tabId` sub-window) under `root`. */
export async function sendFilesEnvCommand(root: ParentNode | null, windowId: string, command: FilesEnvCommand, tabId?: string): Promise<FilesEnvCommandResult> {
  if (!root) return { ok: false, code: "window_not_mounted", message: "Window commands are unavailable in this shell." }
  const windowEl = [...root.querySelectorAll<HTMLElement>("[data-window-id]")].find(element => element.dataset.windowId === windowId) ?? null
  if (!windowEl) return { ok: false, code: "window_not_mounted", message: `Window "${windowId}" is not mounted on screen.` }
  const scope = tabId
    ? [...windowEl.querySelectorAll<HTMLElement>("[data-tab-subwindow]")].find(element => element.dataset.tabSubwindow === tabId) ?? windowEl
    : windowEl
  return sendFilesEnvCommandToScope(scope, command)
}

/** Listens for S7 commands on the nearest ancestor matching `hostSelector` (including the element itself). */
export function useFilesEnvCommands(ref: RefObject<HTMLElement | null>, hostSelector: string, run: (envelope: FilesEnvCommandEnvelope) => void): void {
  useEffect(() => {
    const node = ref.current
    const host = node?.closest<HTMLElement>(hostSelector) ?? null
    if (!host) return
    const listener = (event: Event) => run((event as CustomEvent<FilesEnvCommandEnvelope>).detail)
    host.addEventListener(eventName, listener)
    return () => host.removeEventListener(eventName, listener)
  })
}
