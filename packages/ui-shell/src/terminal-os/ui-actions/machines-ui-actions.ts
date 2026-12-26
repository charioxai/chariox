// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Slice S5 (Machines & Kernels) UI actions (UI plan part C, C1).
// Each handler runs the real Navigator/domain RPC or dispatches a MachineCommand to the component's own React handler.
import {
  kernelSupportsKernelRestart,
  updateThenRestartHint,
  type Navigator,
  type OutlineKernel,
  type OutlineRoom,
  type PendingKernelRemoval,
} from "@chariox/terminal-domain"
import { UiActionFailure } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-hub.js"
import {
  changeQueuedExec,
  restartKernel,
  runSessionProcessRemotely,
  startSessionProcessNow,
  stopSessionProcesses,
} from "@chariox/terminal-domain/dist/data/machines-ui-actions.js"
import { activeDesk, activeTabForFrame, type WindowFrame } from "@chariox/terminal-os-model"

import type { MachineCommand, MachineCommandResult } from "../machines/machine-commands.js"
import type { ShellUiContext } from "./shell-ui-actions.js"

export type MachinesUiContext = ShellUiContext & {
  readonly machineCommand?: (command: MachineCommand) => Promise<MachineCommandResult>
  readonly navigator: ShellUiContext["navigator"] & Partial<Pick<Navigator, "forgetKernel" | "forgetMachine" | "listPendingKernelRemovals" | "undoKernelRemoval">>
}

type Input = Readonly<Record<string, unknown>>
type Value = Readonly<Record<string, unknown>>

const text = (input: Input, key: string): string | undefined => typeof input[key] === "string" ? input[key] as string : undefined
const required = (input: Input, key: string): string => text(input, key) ?? fail("invalid_input", `${key} is required`)
const texts = (input: Input, key: string): readonly string[] | undefined => Array.isArray(input[key]) ? (input[key] as unknown[]).filter((each): each is string => typeof each === "string") : undefined
const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase()
const listed = (names: readonly string[]) => names.length === 0 ? "none" : names.map(name => `"${name}"`).join(", ")

function fail(code: string, message: string): never {
  throw new UiActionFailure(code, message)
}

function kernelNamed(context: MachinesUiContext, machine: string | undefined): OutlineKernel {
  if (machine === undefined) return context.currentKernel ?? fail("machine_not_found", "No machine is open in this shell")
  return context.outline.find(kernel => kernel.id === machine) ?? context.outline.find(kernel => same(kernel.name, machine))
    ?? fail("machine_not_found", `No machine "${machine}". Machines: ${listed(context.outline.map(kernel => kernel.name))}`)
}

function roomNamed(context: MachinesUiContext, machine: string | undefined, room: string): { readonly kernel: OutlineKernel; readonly entry: OutlineRoom } {
  const kernels = machine === undefined ? context.outline : [kernelNamed(context, machine)]
  const all = kernels.flatMap(kernel => kernel.projects.flatMap(project => project.rooms.map(entry => ({ kernel, entry }))))
  const byId = all.filter(found => found.entry.room.id === room)
  const matches = byId.length > 0 ? byId : all.filter(found => same(found.entry.room.title, room))
  if (matches.length === 1) return matches[0]!
  if (matches.length === 0) fail("room_not_found", `No Room "${room}"${machine ? ` on ${kernels[0]!.name}` : ""}`)
  return fail("ambiguous_room", `Several Rooms are called "${room}": on ${listed(matches.map(found => found.kernel.name))}. Name the machine.`)
}

function agentOf(entry: OutlineRoom, agent: string): string {
  const found = entry.agents.find(candidate => candidate.id === agent || candidate.agentRef === agent)
    ?? entry.agents.find(candidate => same(candidate.name ?? "", agent))
  return found?.id ?? fail("agent_not_found", `No agent "${agent}" in Room "${entry.room.title}". Agents: ${listed(entry.agents.map(candidate => candidate.name ?? candidate.id))}`)
}

function targetWindow(context: MachinesUiContext, windowId: string | undefined): WindowFrame | null {
  if (windowId !== undefined) {
    for (const desk of context.state.desks) {
      const frame = desk.windows.find(candidate => candidate.id === windowId)
      if (frame) return frame
    }
    fail("window_not_found", `No window "${windowId}"; ui_state lists the open windows`)
  }
  const desk = activeDesk(context.state)
  return desk.windows.find(candidate => candidate.id === desk.focusedWindowId) ?? null
}

async function runCommand(context: MachinesUiContext, command: MachineCommand, missingMessage: string): Promise<Value> {
  if (!context.machineCommand) fail("machines_unavailable", "Machines UI commands are unavailable in this shell")
  const result = await context.machineCommand(command)
  if (!result.ok) {
    if (result.code === "not_applicable") fail("machines_not_open", missingMessage)
    fail(result.code, result.message)
  }
  return result.detail ?? { ok: true }
}

/** Runs one S5 (Machines & Kernels) UI action, or returns null if the action belongs to another slice. */
export async function runMachinesUiAction(context: MachinesUiContext, action: string, input: Input): Promise<Value | null> {
  switch (action) {
    case "kernel.restart": {
      const kernel = kernelNamed(context, required(input, "machine"))
      if (!kernelSupportsKernelRestart(kernel)) {
        fail("restart_unsupported", `${kernel.name} cannot restart right now. ${updateThenRestartHint}`)
      }
      const result = await restartKernel(context.navigator, kernel.id)
      if (!result.ok) fail(result.code, result.reason)
      return { restarted: kernel.name, machine: kernel.id }
    }
    case "kernel.remove": {
      const kernel = kernelNamed(context, required(input, "machine"))
      if (!context.navigator.forgetKernel) fail("kernel_remove_unavailable", "Removing kernels is unavailable in this shell")
      const result = await context.navigator.forgetKernel(kernel.id)
      if (!result.changed) fail("kernel_remove_failed", result.reason)
      return { removed: kernel.name, machine: kernel.id, undo: true }
    }
    case "kernel.undo_remove": {
      const undo = context.navigator.undoKernelRemoval
      if (!undo) fail("no_removed_kernel", "No recently removed kernels are waiting for Undo.")
      let list: readonly PendingKernelRemoval[]
      try {
        list = context.navigator.listPendingKernelRemovals
          ? await context.navigator.listPendingKernelRemovals.call(context.navigator)
          : (context.readPendingKernelRemovals?.() ?? [])
      } catch (error) {
        if (error instanceof UiActionFailure) throw error
        fail("kernel_undo_failed", "Could not read recently removed kernels. Try again.")
      }
      if (list.length === 0) fail("no_removed_kernel", "No recently removed kernels are waiting for Undo.")
      const wanted = text(input, "machine")
      const matches = wanted === undefined
        ? list
        : (() => {
            const byId = list.filter(entry => entry.targetId === wanted)
            return byId.length > 0 ? byId : list.filter(entry => same(entry.kernelName, wanted))
          })()
      if (matches.length === 0) fail("kernel_not_found", `No removed kernel "${wanted}".`)
      if (matches.length > 1) {
        fail("ambiguous_kernel", `Several removed kernels can be restored: ${matches.map(entry => `"${entry.kernelName}"`).join(", ")}. Name one.`)
      }
      const target = matches[0]!
      try {
        await undo.call(context.navigator, target)
      } catch (error) {
        if (error instanceof UiActionFailure) throw error
        fail("kernel_undo_failed", `Could not undo removal of ${target.kernelName}. Try again.`)
      }
      return { undone: target.kernelName, target_id: target.targetId }
    }
    case "kernel.select": {
      const kernel = kernelNamed(context, required(input, "machine"))
      if (!kernel.availability.listed) fail("machine_unavailable", `${kernel.name} is offline and cannot be selected.`)
      const windowId = text(input, "window")
      const frame = targetWindow(context, windowId)
      if (context.machineCommand) {
        const result = await context.machineCommand({ kind: "selectKernel", kernelId: kernel.id, ...(frame ? { windowId: frame.id } : {}) })
        if (result.ok) return { selected: kernel.name, machine: kernel.id, ...(result.detail ?? {}) }
        if (result.code !== "not_applicable") fail(result.code, result.message)
      }
      if (frame && String(activeTabForFrame(frame).kind) === "settings") {
        context.openSettings("machines", kernel.id)
        return { selected: kernel.name, machine: kernel.id, window: frame.id }
      }
      fail("no_kernel_picker", "No open kernel picker or Settings window can select a kernel.")
    }
    case "kernel.copy": {
      const actionArg = required(input, "action")
      if (actionArg === "unlock_vault") fail("person_only", "Unlocking a kernel's Vault requires the person.")
      if (actionArg === "open") {
        const target = required(input, "target")
        return runCommand(
          context,
          { kind: "copy", action: "open", target },
          "The Machines window is not open; open it first with app.open {\"app\":\"machines\"}.",
        )
      }
      if (actionArg === "answer_review") {
        const choice = required(input, "choice")
        return runCommand(
          context,
          { kind: "copy", action: "answer_review", choice },
          "The Copy a kernel here dialog is not open.",
        )
      }
      if (actionArg === "cancel") {
        return runCommand(
          context,
          { kind: "copy", action: "cancel" },
          "The Copy a kernel here dialog is not open.",
        )
      }
      if (actionArg === "start") {
        const source = text(input, "source")
        const project = text(input, "project")
        const includeContext = typeof input.include_context === "boolean" ? input.include_context : undefined
        return runCommand(
          context,
          {
            kind: "copy",
            action: "start",
            ...(source !== undefined ? { source } : {}),
            ...(project !== undefined ? { project } : {}),
            ...(includeContext !== undefined ? { includeContext } : {}),
          },
          "The Copy a kernel here dialog is not open; open it first with kernel.copy {\"action\":\"open\",\"target\":\"...\"}.",
        )
      }
      fail("invalid_input", "action must be open, start, answer_review, cancel or unlock_vault")
    }
    case "kernel.offload_retry": {
      const machine = text(input, "machine")
      const kernel = machine === undefined ? undefined : kernelNamed(context, machine)
      const key = text(input, "key") as "enabled" | "classes" | "max_machines" | "daily_cap_micros" | undefined
      return runCommand(
        context,
        {
          kind: "retryOffloadSave",
          ...(kernel ? { kernelId: kernel.id } : {}),
          ...(key ? { key } : {}),
        },
        "Settings > Machines & kernels has no failed offload save visible to retry.",
      )
    }
    case "machine.view": {
      const tab = text(input, "tab") as "machines" | "images" | undefined
      const expand = text(input, "expand")
      const collapse = text(input, "collapse")
      const toggle = text(input, "toggle")
      const sortByDisk = typeof input.sort_by_disk === "boolean" ? input.sort_by_disk : undefined
      if (tab === undefined && expand === undefined && collapse === undefined && toggle === undefined && sortByDisk === undefined) {
        fail("invalid_input", "Provide at least one of tab, expand, collapse, toggle or sort_by_disk")
      }
      return runCommand(
        context,
        {
          kind: "view",
          ...(tab !== undefined ? { tab } : {}),
          ...(expand !== undefined ? { expand } : {}),
          ...(collapse !== undefined ? { collapse } : {}),
          ...(toggle !== undefined ? { toggle } : {}),
          ...(sortByDisk !== undefined ? { sortByDisk } : {}),
        },
        "The Machines window is not open; open it first with app.open {\"app\":\"machines\"}.",
      )
    }
    case "machine.action": {
      const actionArg = required(input, "action")
      if (actionArg === "create_vault") fail("person_only", "Creating a machine's Vault requires the person.")
      const machine = text(input, "machine")
      const image = text(input, "image")
      const confirm = typeof input.confirm === "boolean" ? input.confirm : undefined
      const command: MachineCommand = {
        kind: "machineAction",
        action: actionArg as Extract<MachineCommand, { readonly kind: "machineAction" }>["action"],
        ...(machine !== undefined ? { machine } : {}),
        ...(image !== undefined ? { image } : {}),
        ...(confirm !== undefined ? { confirm } : {}),
      }
      if (context.machineCommand) {
        const result = await context.machineCommand(command)
        if (result.ok) return result.detail ?? { action: actionArg }
        if (result.code !== "not_applicable") fail(result.code, result.message)
      }
      if (actionArg === "remove" && machine !== undefined && context.navigator.forgetMachine) {
        const result = await context.navigator.forgetMachine(machine)
        if (!result.changed) fail("machine_remove_failed", result.reason)
        return { machine, action: "remove", offline: true }
      }
      fail("machines_not_open", "The Machines window is not open; open it first with app.open {\"app\":\"machines\"}.")
    }
    case "machine.process": {
      const actionArg = required(input, "action") as Extract<MachineCommand, { readonly kind: "process" }>["action"]
      const machine = text(input, "machine")
      const room = text(input, "room")
      const processId = text(input, "process_id")
      const execId = text(input, "exec_id")
      const agent = text(input, "agent")
      const destination = text(input, "destination")
      if (context.machineCommand) {
        const result = await context.machineCommand({
          kind: "process",
          action: actionArg,
          ...(machine !== undefined ? { machine } : {}),
          ...(processId !== undefined ? { processId } : {}),
          ...(execId !== undefined ? { execId } : {}),
          ...(agent !== undefined ? { agent } : {}),
          ...(destination !== undefined ? { destination } : {}),
        })
        if (result.ok) return result.detail ?? { action: actionArg }
        if (result.code !== "not_applicable") fail(result.code, result.message)
      }
      // Direct kernel RPC fallback when the Machines window is closed and the caller named the Room.
      if (room !== undefined) {
        const { kernel, entry } = roomNamed(context, machine, room)
        if (actionArg === "start_now" || actionArg === "cancel") {
          const id = execId ?? fail("invalid_input", "exec_id is required for start_now and cancel")
          const outcome = await changeQueuedExec(context.navigator, kernel.id, entry.room.id, id, actionArg === "start_now" ? "exec_start_now" : "exec_cancel")
          if (!outcome.ok) fail(outcome.code, outcome.reason)
          return { room: entry.room.title, machine: kernel.name, ...(outcome.detail ?? {}) }
        }
        if (actionArg === "run_anyway") {
          const id = processId ?? fail("invalid_input", "process_id is required for run_anyway")
          const outcome = await startSessionProcessNow(context.navigator, kernel.id, entry.room.id, id)
          if (!outcome.ok) fail(outcome.code, outcome.reason)
          return { room: entry.room.title, machine: kernel.name, ...(outcome.detail ?? {}) }
        }
        if (actionArg === "stop") {
          const id = processId ?? fail("invalid_input", "process_id is required for stop")
          const outcome = await stopSessionProcesses(context.navigator, kernel.id, entry.room.id, { kind: "process", process_id: id })
          if (!outcome.ok) fail(outcome.code, outcome.reason)
          return { room: entry.room.title, machine: kernel.name, ...(outcome.detail ?? {}) }
        }
        if (actionArg === "kill_all") {
          const agentId = agentOf(entry, agent ?? fail("invalid_input", "agent is required for kill_all"))
          const outcome = await stopSessionProcesses(context.navigator, kernel.id, entry.room.id, { kind: "agent", agent_id: agentId })
          if (!outcome.ok) fail(outcome.code, outcome.reason)
          return { room: entry.room.title, machine: kernel.name, ...(outcome.detail ?? {}) }
        }
        if (actionArg === "run_on") {
          const id = processId ?? fail("invalid_input", "process_id is required for run_on")
          const destKernel = kernelNamed(context, destination ?? fail("invalid_input", "destination is required for run_on"))
          const outcome = await runSessionProcessRemotely(context.navigator, kernel.id, entry.room.id, id, destKernel.id)
          if (!outcome.ok) fail(outcome.code, outcome.reason)
          return { room: entry.room.title, machine: kernel.name, destination: destKernel.name, ...(outcome.detail ?? {}) }
        }
      }
      fail("machines_not_open", "The Machines window is not open; open it first with app.open {\"app\":\"machines\"} or supply room to run the process command directly.")
    }
    default:
      return null
  }
}

/** The control an S5 action acts on, for the pointer and the ring, or null for non-S5 actions. */
export function machinesUiControl(action: string, input: Input, focusedWindowId: string | null = null): string | null {
  switch (action) {
    case "kernel.select": {
      const id = text(input, "window") ?? focusedWindowId
      return id ? `window:${id}` : "dock:machines"
    }
    case "kernel.offload_retry":
      return "dock:settings"
    case "kernel.restart":
    case "kernel.remove":
    case "kernel.undo_remove":
    case "kernel.copy":
    case "machine.view":
    case "machine.action":
    case "machine.process":
      return "dock:machines"
    default:
      return null
  }
}
