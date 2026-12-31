// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Commands for the Machines & Kernels surfaces (S5 UI actions).
// Each command runs the component's own real React handler; no synthetic clicks.
import { useLayoutEffect, type RefObject } from "react"

export type MachineCommand =
  | {
      readonly kind: "view"
      readonly tab?: MachinesTab
      readonly expand?: string
      readonly collapse?: string
      readonly toggle?: string
      readonly sortByDisk?: boolean
    }
  | {
      readonly kind: "machineAction"
      readonly action:
        | "start"
        | "stop"
        | "restart"
        | "delete"
        | "keep_running"
        | "retry"
        | "start_fresh"
        | "retry_copy"
        | "remove"
        | "launch_image"
        | "delete_image"
        | "confirm"
        | "cancel_confirm"
      readonly machine?: string
      readonly image?: string
      readonly confirm?: boolean
    }
  | {
      readonly kind: "process"
      readonly action:
        | "start_now"
        | "cancel"
        | "run_anyway"
        | "stop"
        | "kill_all"
        | "run_on"
        | "confirm_kill_all"
        | "cancel_kill_all"
      readonly machine?: string
      readonly processId?: string
      readonly execId?: string
      readonly agent?: string
      readonly destination?: string
    }
  | {
      readonly kind: "copy"
      readonly action: "open" | "start" | "answer_review" | "cancel"
      readonly target?: string
      readonly source?: string
      readonly project?: string
      readonly includeContext?: boolean
      readonly choice?: string
    }
  | {
      readonly kind: "retryOffloadSave"
      readonly kernelId?: string
      readonly key?: "enabled" | "classes" | "max_machines" | "daily_cap_micros"
    }
  | {
      readonly kind: "selectKernel"
      readonly kernelId: string
      readonly windowId?: string
    }

export interface MachineCommandEnvelope {
  readonly command: MachineCommand
  handled: boolean
  code?: string
  message?: string
  detail?: Readonly<Record<string, unknown>>
  pending?: Promise<void>
}

export type MachineCommandResult =
  | { readonly ok: true; readonly detail?: Readonly<Record<string, unknown>> }
  | { readonly ok: false; readonly code: string; readonly message: string }

const eventName = "machine-command"

export function mergeMachineDetail(envelope: MachineCommandEnvelope, patch: Readonly<Record<string, unknown>>): void {
  envelope.detail = envelope.detail ? { ...envelope.detail, ...patch } : patch
}

export function attachMachinePending(envelope: MachineCommandEnvelope, work: Promise<void>): void {
  const previous = envelope.pending
  envelope.pending = previous ? previous.then(() => work) : work
}

export function failMachineEnvelope(envelope: MachineCommandEnvelope, code: string, message: string): void {
  envelope.handled = true
  if (!envelope.code) {
    envelope.code = code
    envelope.message = message
  }
}

/** Dispatches a Machines & Kernels command on the shell document so both windows and portalled dialogs receive it. */
export async function sendMachineCommand(scope: Document | HTMLElement | null, command: MachineCommand): Promise<MachineCommandResult> {
  const doc = scope ? ("ownerDocument" in scope && scope.ownerDocument ? scope.ownerDocument : scope as Document) : null
  const view = doc?.defaultView
  if (!doc || !view) return { ok: false, code: "no_shell", message: "The shell document is unavailable." }
  const detail: MachineCommandEnvelope = { command, handled: false }
  doc.dispatchEvent(new view.CustomEvent<MachineCommandEnvelope>(eventName, { detail }))
  if (detail.pending) await detail.pending
  if (!detail.handled) return { ok: false, code: detail.code ?? "not_applicable", message: detail.message ?? `No open Machines control for ${command.kind}.` }
  if (detail.code) return { ok: false, code: detail.code, message: detail.message ?? detail.code }
  return { ok: true, ...(detail.detail ? { detail: detail.detail } : {}) }
}

export type MachinesTab = string
type MachineViewCommand = Extract<MachineCommand, { readonly kind: "view" }>

/** What a Machines window tells the view command about its tabs. */
export interface MachinesTabs<T extends MachinesTab = MachinesTab> {
  readonly tabs: readonly T[]
  readonly tabLabels?: Readonly<Partial<Record<T, string>>>
  /** The tab whose content shows now; null while another view covers it. */
  readonly shown: () => T | null
  readonly select: (tab: T) => void
}

const tabLabel = (tab: MachinesTab, labels?: Readonly<Record<string, string | undefined>>): string =>
  labels?.[tab] ?? (tab === "machines" ? "Machines" : tab === "images" ? "Images" : tab)

/**
 * The window's half of a view command. It switches the tab, and hands what is left to the machine table once the table shows:
 * a table that is not on screen has no listener yet.
 */
export function runMachinesTabCommand<T extends MachinesTab = MachinesTab>(envelope: MachineCommandEnvelope, doc: Document, window: MachinesTabs<T>): void {
  if (envelope.command.kind !== "view") return
  const { tab, ...rest } = envelope.command as MachineViewCommand
  const forTable = rest.expand !== undefined || rest.collapse !== undefined || rest.toggle !== undefined || rest.sortByDisk !== undefined
  if (tab === undefined) {
    if (window.shown() !== "machines") failMachineEnvelope(envelope, "machine_list_hidden", "The machine list is not showing; add \"tab\":\"machines\" to show it.")
    return
  }
  if (!window.tabs.includes(tab as T)) {
    return failMachineEnvelope(
      envelope,
      "tab_unavailable",
      `This Machines window has no ${tabLabel(tab, window.tabLabels)} tab (available: ${window.tabs.join(", ")}).`,
    )
  }
  if (tab !== "machines" && forTable) {
    return failMachineEnvelope(
      envelope,
      "invalid_input",
      `expand, collapse, toggle and sort_by_disk work on the Machines tab, not on ${tabLabel(tab, window.tabLabels)}.`,
    )
  }
  envelope.handled = true
  attachMachinePending(envelope, (async () => {
    if (window.shown() !== tab) window.select(tab as T)
    for (let turn = 0; turn < 20 && window.shown() !== tab; turn++) await new Promise(resolve => setTimeout(resolve, 50))
    if (window.shown() !== tab) return failMachineEnvelope(envelope, "tab_not_shown", "The tab has not changed: another window is open and asks a question first. The tab opens once it is answered.")
    mergeMachineDetail(envelope, { tab })
    if (!forTable) return
    // The tab is drawn a moment before its table listens. A command nobody took changed nothing, so it can be sent again.
    let result = await sendMachineCommand(doc, rest)
    for (let turn = 0; turn < 20 && !result.ok && result.code === "not_applicable"; turn++) {
      await new Promise(resolve => setTimeout(resolve, 50))
      result = await sendMachineCommand(doc, rest)
    }
    if (result.ok) mergeMachineDetail(envelope, result.detail ?? {})
    else failMachineEnvelope(envelope, result.code, result.message)
  })())
}

/** Listens for Machines & Kernels commands on the owning document while the component's element is mounted.
 * Attached in the same commit that shows the element: the window hands a command on as soon as it sees the tab. It listens from the moment the
 * component is on screen: a command that waited for the tab goes to its table right then. */
export function useMachineCommands(ref: RefObject<HTMLElement | null>, run: (envelope: MachineCommandEnvelope) => void): void {
  useLayoutEffect(() => {
    const doc = ref.current?.ownerDocument
    if (!doc) return
    const listener = (event: Event) => run((event as CustomEvent<MachineCommandEnvelope>).detail)
    doc.addEventListener(eventName, listener)
    return () => doc.removeEventListener(eventName, listener)
  })
}
