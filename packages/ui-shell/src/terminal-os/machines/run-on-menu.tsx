// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo } from "react"
import type { KernelId } from "@chariox/terminal-domain"
import { ActionControl } from "../action-control.js"
import type { JobDestination, MachineNode } from "../data/process-tree.js"
import { MachineRowMenu } from "./row-menu.js"

const memory = (bytes: number) => `${(bytes / 1073741824).toFixed(1)} GiB`

function machineLoad(rows: MachineNode["rows"]): string {
  if (rows === null) return "CPU — · Memory —"
  let cpuMillis = 0
  let residentBytes = 0
  for (const row of rows) {
    cpuMillis += row.cpu_millis
    residentBytes += row.resident_set_bytes
  }
  return `CPU ${(cpuMillis / 10).toFixed(1)}% · Memory ${memory(residentBytes)}`
}

// Keep destinations visible while placement through the kernel is unavailable.
export const RunOnMenu = memo(function RunOnMenu({node, machines, available, disabled, onPlace}: {readonly node: MachineNode; readonly machines: readonly MachineNode[]; readonly available: boolean; readonly disabled?: boolean; readonly onPlace?: (kernel: string) => void}) {
  if (!available) return null
  if (node.launch && onPlace) {
    return <MachineRowMenu placement label={`Run ${node.launch.command_line} on another machine`}>{close => (node.launch?.placeable_on ?? []).map(kernel =>
      <ActionControl key={kernel} action="machine.process"><button type="button" role="menuitem" className="agent-option-choice" disabled={disabled} onClick={() => { close(); onPlace(kernel) }}>{kernel}</button></ActionControl>
    )}</MachineRowMenu>
  }
  return <MachineRowMenu placement label={`Run process ${node.process!.pid} on another machine`}>{() => <>
    {machines.map(machine => {
      const load = machineLoad(machine.rows)
      return <ActionControl key={machine.id} action="machine.process"><button type="button" role="menuitem" className="agent-option-choice" disabled><span>{machine.label}</span><small>{load}</small><small>Process placement is not available yet</small></button></ActionControl>
    })}
    <hr/><ActionControl action="machine.process"><button type="button" role="menuitem" className="agent-option-choice" data-disposable-vm disabled>Disposable VM<small>Process placement is not available yet</small></button></ActionControl>
  </>}</MachineRowMenu>
})

/** A held command moves to a connected machine of the owner through the kernel that holds it. */
export const RunOnJobMenu = memo(function RunOnJobMenu({destinations, busy, run}: { readonly destinations: readonly JobDestination[]; readonly busy: boolean; readonly run: (kernel: KernelId) => Promise<boolean>}) {
  return <MachineRowMenu placement label="Run this command on another machine">{close => <>
    {destinations.map(({kernel, label, rows}) => {
      const load = machineLoad(rows)
      return <ActionControl key={kernel} action="machine.process"><button type="button" role="menuitem" className="agent-option-choice" disabled={busy} onClick={() => { void run(kernel).then(placed => { if (placed) close() }) }}><span>{label}</span><small>{load}</small></button></ActionControl>
    })}
    <hr/><ActionControl action="machine.process"><button type="button" role="menuitem" className="agent-option-choice" data-disposable-vm disabled>Disposable VM<small>Process placement is not available yet</small></button></ActionControl>
  </>}</MachineRowMenu>
})
