// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { kernelTimeFromHealth, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { expectRoomTerminalResult, listRoomTerminalsRequest } from "@chariox/kernel-client/room-terminal"
import { expectRunCommandResult, runCommandRequest } from "@chariox/kernel-client/run-command"

type KernelRequester = Pick<Navigator, "requestKernel">

/** Reads the machine's daemon health timestamp for clock synchronization through the data plane. */
export async function readMachineClockTime(navigator: KernelRequester, kernelId: KernelId): Promise<number> {
  return kernelTimeFromHealth(await navigator.requestKernel(kernelId, { GetDaemonHealth: null }))
}

/** Reads running and recent workspace commands in a Room through the data plane. */
export async function readRoomCommandExecs(navigator: KernelRequester, kernelId: KernelId, roomId: string) {
  const response = await navigator.requestKernel(
    kernelId,
    runCommandRequest({ kind: "room_workspace", session_id: roomId }, { operation: "exec_list" }),
  )
  return expectRunCommandResult(response, "exec_listed").execs
}

/** Reads terminal summaries in a Room so Machines rows show the same titles as Terminal views. */
export async function readRoomTerminals(navigator: KernelRequester, kernelId: KernelId, roomId: string) {
  const response = await navigator.requestKernel(kernelId, listRoomTerminalsRequest({ sessionId: roomId }))
  return expectRoomTerminalResult(response, "listed").terminals
}
