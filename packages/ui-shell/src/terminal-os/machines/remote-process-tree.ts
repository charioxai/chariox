// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Remote job processes belong to the home kernel's Health view, while their memory and CPU belong to the remote machine.
import type { OutlineKernel } from "@chariox/terminal-domain"
import { processRowFreshMs, type HealthProcess } from "../health/process-feed.js"
import type { MachineNode, RoomSamples, TreeOrder } from "../data/process-tree.js"

function stateOf(rows: readonly HealthProcess[]): string {
  let waitingCount = 0
  for (const row of rows) if (row.state.kind !== "running") waitingCount += 1
  return waitingCount > 0 ? `${waitingCount} waiting` : "Running"
}

export function remoteProcessSections(kernel: OutlineKernel, samples: RoomSamples, now: number | null, known: boolean, order: TreeOrder): readonly MachineNode[] {
  const allocations = new Map<string, { readonly label: string; readonly rooms: MachineNode[] }>()
  for (const project of kernel.projects) for (const entry of project.rooms) {
    const roomId = JSON.stringify([kernel.id, entry.room.id])
    const roomSamples = samples[roomId]
    if (!roomSamples || roomSamples.length === 0 || now === null) continue
    const machines = new Map<string, HealthProcess[]>()
    for (const row of roomSamples) {
      if (!row.placement || now - row.sampled_at_ms > processRowFreshMs) continue
      const label = row.placement.machine_label
      let list = machines.get(label)
      if (!list) { list = []; machines.set(label, list) }
      list.push(row)
    }
    if (machines.size === 0) continue
    const agentsById = new Map<string, string>()
    for (const agent of entry.agents) {
      const id = agent.id
      if (!agentsById.has(id)) agentsById.set(id, agent.name)
    }
    for (const [machine, rows] of machines) {
      const allocationId = `remote:${kernel.id}:${machine}`, id = `${allocationId}:${entry.room.id}`
      const owners = new Map<string, HealthProcess[]>()
      for (const row of rows) {
        const key = `${row.owner.kind}:${row.owner.id}`
        let list = owners.get(key)
        if (!list) { list = []; owners.set(key, list) }
        list.push(row)
      }
      const children = order.sort([...owners].map(([ownerId, processes]): MachineNode => {
        const owner = processes[0]!.owner, target = { kernel: kernel.id, room: entry.room.id, owner }
        return { id: `${id}:${ownerId}`, kind: "owner", label: owner.kind === "agent" ? agentsById.get(owner.id) ?? "Agent" : "Terminal", state: stateOf(processes), rows: known ? processes : null, children: order.sort(processes.map((process): MachineNode => ({ id: `${id}:${process.process_id}`, kind: "process", label: process.state.kind === "running" ? process.command : process.state.command_line || process.command, detail: `${process.pid === 0 ? "PID —" : `PID ${process.pid}`} · age ${Math.floor(process.age_ms / 1000)}s`, sinceMs: process.sampled_at_ms - process.age_ms, state: stateOf([process]), rows: known ? [process] : null, children: [], target, process }))), target }
      }))
      const room: MachineNode = { id, kind: "room", label: `${project.name} / ${entry.room.title}`, state: stateOf(rows), rows: known ? rows : null, children }
      const held = allocations.get(allocationId)
      if (held) held.rooms.push(room)
      else allocations.set(allocationId, { label: `${machine}${rows[0]!.placement!.address ? ` · ${rows[0]!.placement!.address}` : ""}`, rooms: [room] })
    }
  }
  return order.sort([...allocations].map(([id, allocation]): MachineNode => {
    const allRows = allocation.rooms.flatMap(room => room.rows ?? [])
    return { id, kind: "remote_job", label: allocation.label, state: stateOf(allRows), rows: known ? allRows : null, children: order.sort(allocation.rooms) }
  }))
}
