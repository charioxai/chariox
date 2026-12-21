// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Commands for the Machines & Kernels surfaces (S5 UI actions).
// Each command runs the component's own real React handler; no synthetic clicks.
import { useEffect, type RefObject } from "react"

export type MachineCommand =
  | {
      readonly kind: "view"
      readonly tab?: "machines" | "images"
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
      readonly kind: "undoKernelRemoval"
      readonly machine?: string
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

/** Listens for Machines & Kernels commands on the owning document while the component's element is mounted. */
export function useMachineCommands(ref: RefObject<HTMLElement | null>, run: (envelope: MachineCommandEnvelope) => void): void {
  useEffect(() => {
    const doc = ref.current?.ownerDocument
    if (!doc) return
    const listener = (event: Event) => run((event as CustomEvent<MachineCommandEnvelope>).detail)
    doc.addEventListener(eventName, listener)
    return () => doc.removeEventListener(eventName, listener)
  })
}
