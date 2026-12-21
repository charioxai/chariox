// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel RPC helpers for S5 Machines & Kernels UI actions.
// Deep-imported only by the lazy UI-surface chunk so first-load bundle bytes stay unchanged
// and views never call navigator.requestKernel directly.
import { expectRunCommandResult, runCommandRequest } from "@chariox/kernel-client/run-command"

import {
  restartKernelRequest,
  type KernelId,
  type Navigator,
} from "../index.js"

export type MachineActionOutcome =
  | { readonly ok: true; readonly detail?: Readonly<Record<string, unknown>> }
  | { readonly ok: false; readonly code: string; readonly reason: string }

/** Hot-reloads a connected kernel, as KernelRestartButton does. */
export async function restartKernel(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
): Promise<MachineActionOutcome> {
  try {
    const reply = await navigator.requestKernel(kernelId, restartKernelRequest as never)
    if (!("KernelRestarting" in reply)) return { ok: false, code: "restart_refused", reason: "The kernel did not confirm the restart." }
    return { ok: true, detail: { restarted: kernelId } }
  } catch (error) {
    return { ok: false, code: "restart_refused", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Runs a queued process of a Room immediately, ignoring its resource limit, as MachineTree's Run anyway action does. */
export async function startSessionProcessNow(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  processId: string,
): Promise<MachineActionOutcome> {
  try {
    const reply = await navigator.requestKernel(kernelId, { StartSessionProcessNow: { session_id: sessionId, process_id: processId } })
    if (!("SessionProcessStartedNow" in reply)) return { ok: false, code: "process_start_failed", reason: "The kernel did not confirm starting the process." }
    return { ok: true, detail: { process_id: processId, started: true } }
  } catch (error) {
    return { ok: false, code: "process_start_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Stops one Room process or all processes owned by an agent, as MachineTree's Stop/Kill all actions do. */
export async function stopSessionProcesses(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  target: { readonly kind: "process"; readonly process_id: string } | { readonly kind: "agent"; readonly agent_id: string },
): Promise<MachineActionOutcome> {
  try {
    const reply = await navigator.requestKernel(kernelId, { StopSessionProcesses: { session_id: sessionId, target } })
    if (!("SessionProcessesStopped" in reply)) return { ok: false, code: "process_stop_failed", reason: "The kernel did not confirm stopping the process." }
    return { ok: true, detail: target.kind === "process" ? { process_id: target.process_id, stopped: true } : { agent_id: target.agent_id, stopped: true } }
  } catch (error) {
    return { ok: false, code: "process_stop_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Moves a held Room process to another connected kernel, as RunOnJobMenu does. */
export async function runSessionProcessRemotely(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  processId: string,
  destinationKernelId: KernelId,
): Promise<MachineActionOutcome> {
  try {
    const reply = await navigator.requestKernel(kernelId, { RunSessionProcessRemotely: { session_id: sessionId, process_id: processId, kernel: destinationKernelId } })
    if (!("SessionProcessRemoteStarted" in reply)) return { ok: false, code: "process_move_failed", reason: "The kernel did not confirm moving the command." }
    return { ok: true, detail: { process_id: processId, destination: destinationKernelId } }
  } catch (error) {
    return { ok: false, code: "process_move_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Starts now or cancels a queued terminal command in a Room workspace, as MachineTree's Start now / Cancel actions do. */
export async function changeQueuedExec(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  execId: string,
  operation: "exec_start_now" | "exec_cancel",
): Promise<MachineActionOutcome> {
  try {
    const reply = await navigator.requestKernel(kernelId, runCommandRequest({ kind: "room_workspace", session_id: sessionId }, { operation, exec_id: execId }))
    expectRunCommandResult(reply, operation === "exec_start_now" ? "exec_opened" : "exec_cancelled")
    return { ok: true, detail: { exec_id: execId, operation } }
  } catch (error) {
    return { ok: false, code: "exec_change_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}
