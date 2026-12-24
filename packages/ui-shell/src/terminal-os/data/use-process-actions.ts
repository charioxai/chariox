// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { Navigator } from "@chariox/terminal-domain"
import { expectRunCommandResult, runCommandRequest } from "@chariox/kernel-client/run-command"
import { roomKey, type MachineNode } from "../machines/process-tree.js"
import { processChangeMs, processChanges, type ProcessChange } from "./process-changes.js"
import { useKeyedAction, useOptimisticAction } from "./use-action.js"

type Notify = (message: string) => void
const failureMessage = "Could not change this command"
/** One press. Each ends or takes back its own change, also when the same row is pressed again before the machine has answered. */
interface Press { readonly id: string; readonly node: MachineNode; end: () => void }
let presses = 0
const press = (node: MachineNode): Press => ({ id: String(++presses), node, end: () => {} })

/**
 * Stops, starts and cancels a command of a machine. The list shows the result with the press: a stopped command is gone, a waiting one runs. The
 * change is taken back when the machine refuses it, and ends by itself once the machine's own list has had time to say the same.
 */
export function useProcessActions(navigator: Navigator, notify: Notify) {
  const changes = processChanges(navigator)
  const show = (change: ProcessChange) => {
    changes.update(before => [...before, change])
    const end = () => changes.update(before => before.includes(change) ? before.filter(other => other !== change) : before)
    return end
  }
  const options = (changeOf: (node: MachineNode) => ProcessChange, send: (node: MachineNode) => Promise<void>) => ({
    key: (one: Press) => one.id,
    apply: (one: Press) => one.end = show(changeOf(one.node)),
    send: (one: Press) => send(one.node),
    onConfirmed: (_result: void, one: Press) => { setTimeout(one.end, processChangeMs) },
    failureMessage, notify,
  })
  const roomOf = (node: MachineNode) => roomKey(node.target!.kernel, node.target!.room)
  const stop = useOptimisticAction<[Press]>("machines.process-stop", options(
    node => node.process ? { room: roomOf(node), kind: "stopped", processId: node.process.process_id } : { room: roomOf(node), kind: "stopped-all", processIds: new Set(node.children.flatMap(child => child.process ? [child.process.process_id] : [])) },
    async node => {
      const target = node.target!
      const response = await navigator.requestKernel(target.kernel, { StopSessionProcesses: { session_id: target.room, target: node.process ? { kind: "process", process_id: node.process.process_id } : { kind: "agent", agent_id: target.owner.id } } })
      if (!response.SessionProcessesStopped) throw Error("The process could not be stopped. Try again.")
    }))
  const start = useOptimisticAction<[Press]>("machines.process-start", options(
    node => ({ room: roomOf(node), kind: "started", processId: node.process!.process_id }),
    async node => {
      const response = await navigator.requestKernel(node.target!.kernel, { StartSessionProcessNow: { session_id: node.target!.room, process_id: node.process!.process_id } })
      if (!response.SessionProcessStartedNow) throw Error("The process could not be started. Try again.")
    }))
  const queued = async (node: MachineNode, operation: "exec_start_now" | "exec_cancel") => {
    const target = node.target!
    const response = await navigator.requestKernel(target.kernel, runCommandRequest({ kind: "room_workspace", session_id: target.room }, { operation, exec_id: node.launch!.exec_id }))
    expectRunCommandResult(response, operation === "exec_start_now" ? "exec_opened" : "exec_cancelled")
  }
  const cancelQueued = useOptimisticAction<[Press]>("machines.launch-cancel", options(node => ({ room: roomOf(node), kind: "cancelled", execId: node.launch!.exec_id }), node => queued(node, "exec_cancel")))
  // The command comes back as a process under a new id, so its waiting row stays until the machine lists it.
  const startQueued = useKeyedAction("machines.launch-start", (node: MachineNode) => node.id, (node: MachineNode) => queued(node, "exec_start_now"), { failureMessage, notify })
  return { stop: (node: MachineNode) => stop.run(press(node)), start: (node: MachineNode) => start.run(press(node)), cancelQueued: (node: MachineNode) => cancelQueued.run(press(node)), startQueued: startQueued.run }
}
