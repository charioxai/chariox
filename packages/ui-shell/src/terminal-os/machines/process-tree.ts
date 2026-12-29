// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { kernelRemovable, type KernelId, type KernelsState, type OutlineKernel } from "@chariox/terminal-domain"
import {
  aggregateMachineStatus,
  kernelSupportsJobPlacement,
  nodeIsConnected,
  outlineKernelIsConnected,
  outlineKernelStatus,
  type MachineNodeStatus,
} from "../data/machine-tree-connectivity.js"
import { kernelTooOldForUiSurface } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-minimum.js"
import type { ExecSummary } from "@chariox/kernel-client/run-command"
import type { DiskUsageEntry, RoomDiskUsage } from "./disk-usage.js"
import { kernelLastSeenText, shortKernelId } from "../../ui/kernel-removal-copy.js"
import { splitMachineName } from "../machine-name.js"
import { processRowFreshMs, type HealthProcess } from "../health/process-feed.js"
import { remoteProcessSections } from "./remote-process-tree.js"

export type RoomExecs = Readonly<Record<string, readonly ExecSummary[]>>
export type RoomSamples = Readonly<Record<string, readonly HealthProcess[]>>
export const roomKey = (kernel: string, room: string) => JSON.stringify([kernel, room])
export interface ProcessTarget { readonly kernel: KernelId; readonly room: string; readonly owner: HealthProcess["owner"] }
export interface MachineNode {
  readonly id: string
  readonly kind: "machine" | "kernel" | "remote_job" | "room" | "owner" | "process"
  readonly label: string
  /** The kernel a "kernel" node stands for. */
  readonly kernelId?: KernelId
  readonly detail?: string
  readonly sinceMs?: number | null
  readonly status?: MachineNodeStatus
  readonly state: string
  readonly disk?: readonly DiskUsageEntry[] | null
  readonly rows: readonly HealthProcess[] | null
  readonly children: readonly MachineNode[]
  readonly target?: ProcessTarget
  readonly launch?: ExecSummary
  readonly process?: HealthProcess
  /** Row 500: a "kernel" node a person may remove (Settings' Remove): at once, or after a question because it may come back. */
  readonly removable?: "plain" | "confirm"
  /** A "kernel" node of the person's own that is open here but too old to offer this screen to its agents. */
  readonly screenNeedsUpdate?: true
}
const enrolledJobPlacementProtocol = 1013

export interface JobDestination {
  readonly kernel: KernelId
  readonly label: string
  readonly rows: MachineNode["rows"]
}

export function jobDestinations(source: MachineNode, machines: readonly MachineNode[], kernels: KernelsState): readonly JobDestination[] {
  if (source.process?.state.kind !== "held" || !source.process.process_id.startsWith("job-") || !source.target) return []
  const origin = source.target.kernel
  if (!kernelSupportsJobPlacement(kernels, origin, enrolledJobPlacementProtocol)) return []
  return machines.flatMap(machine => {
    if (machine.children.some(kernel => kernel.kernelId === origin)) return []
    const online = machine.children.filter(kernel => kernel.kernelId && nodeIsConnected(kernel)
      && kernels.byId[kernel.kernelId]?.machinePresence === "online")
    return online.flatMap(kernel => kernel.kernelId ? [{
      kernel: kernel.kernelId,
      label: online.length > 1 ? `${machine.label} · ${kernel.label}` : machine.label,
      rows: kernel.rows,
    }] : [])
  })
}

/** Retain each sibling's first position across samples, activity updates and reconnections. */
export class TreeOrder {
  private readonly positions = new Map<string, number>()
  private readonly machines = new Map<string, string>()
  machineId(identities: readonly string[]): string {
    const id = identities.map(identity => this.machines.get(identity)).find(identity => identity !== undefined) ?? identities[0]!
    for (const identity of identities) this.machines.set(identity, id)
    return id
  }
  sort<T extends { readonly id: string }>(rows: readonly T[]): T[] {
    for (const row of rows) if (!this.positions.has(row.id)) this.positions.set(row.id, this.positions.size)
    return [...rows].sort((a, b) => this.positions.get(a.id)! - this.positions.get(b.id)!)
  }
}
const totalDisk = (children: readonly MachineNode[]) => children.some(child => child.disk === null || child.disk === undefined) ? null : children.flatMap(child => child.disk ?? [])
const totalRows = (children: readonly MachineNode[]) => children.some(child => child.rows === null) ? null : children.flatMap(child => child.rows ?? [])
export const queuedLaunches = (node: MachineNode): number => node.launch?.state.kind === "queued" ? 1 : node.children.reduce((sum, child) => sum + queuedLaunches(child), 0)
const waiting = (rows: readonly HealthProcess[] | null) => rows?.filter(row => row.state.kind !== "running").length ?? 0
const aggregateState = (rows: readonly HealthProcess[] | null, queued = 0) => waiting(rows) + queued ? `${waiting(rows) + queued} waiting` : rows?.length ? "Running" : "—"
export const processState = (row: HealthProcess) => row.state.kind === "running" ? "Running" : `Waiting — ${row.state.reason} limit`

export function machineTree(outline: readonly OutlineKernel[], kernels: KernelsState, samples: RoomSamples, times: ReadonlyMap<string, number | null>, titles: Readonly<Record<string, string>>, order: TreeOrder, disk: RoomDiskUsage = {}, execs: RoomExecs = {}, identity?: (id: KernelId, physicalId: string | null | undefined) => string | undefined): MachineNode[] {
  const machines = new Map<string, MachineNode[]>()
  const outlineByNodeId = new Map<string, OutlineKernel>()
  for (const kernel of outline) {
    outlineByNodeId.set(`kernel:${kernel.id}`, kernel)
    const now = times.get(kernel.id) ?? null
    const known = outlineKernelIsConnected(kernel) && now !== null
    const rooms = order.sort(kernel.projects.flatMap(project => project.rooms.map(entry => {
      const id = roomKey(kernel.id, entry.room.id)
      const observed = samples[id]?.filter(row => !row.placement)
      const occupancy = disk[id]?.map(item => now !== null && now - item.sampled_at_ms <= 90000 ? item : {...item, used_bytes: null}) ?? null
      const agentsById = new Map<string, (typeof entry.agents)[number]>()
      for (const agent of entry.agents) {
        const agentId = agent.id
        if (!agentsById.has(agentId)) agentsById.set(agentId, agent)
      }
      const diskByOwner = known && occupancy ? new Map<string, DiskUsageEntry[]>() : null
      const diskByProcess = known && occupancy ? new Map<string, DiskUsageEntry[]>() : null
      if (known && occupancy && diskByOwner && diskByProcess) {
        for (const item of occupancy) {
          if (item.owner) {
            const ownerKey = `${item.owner.kind}:${item.owner.id}`
            let list = diskByOwner.get(ownerKey)
            if (!list) { list = []; diskByOwner.set(ownerKey, list) }
            list.push(item)
          }
          const processId = item.process_id
          if (processId) {
            let list = diskByProcess.get(processId)
            if (!list) { list = []; diskByProcess.set(processId, list) }
            list.push(item)
          }
        }
      }
      // A late sample makes measurements unknown, not the process absent. Only
      // the next authoritative process list can remove a remembered row.
      const measured = (rows: readonly HealthProcess[]) => known && now !== null && rows.every(row => now - row.sampled_at_ms <= processRowFreshMs) ? rows : null
      const owners = new Map<string, HealthProcess[]>()
      for (const row of observed ?? []) {
        const key = `${row.owner.kind}:${row.owner.id}`
        let list = owners.get(key)
        if (!list) { list = []; owners.set(key, list) }
        list.push(row)
      }
      const children = order.sort([...owners].map(([ownerId, rows]): MachineNode => {
        const owner = rows[0]!.owner, target = {kernel: kernel.id, room: entry.room.id, owner}
        const agent = owner.kind === "agent" ? agentsById.get(owner.id) : undefined
        return {id: `${id}:${ownerId}`, kind: "owner", label: owner.kind === "agent" ? agent?.name ?? "Agent" : titles[roomKey(kernel.id, owner.id)] ?? "Terminal", state: aggregateState(rows), sinceMs: owner.kind === "agent" ? agent?.createdAtMs : null, rows: measured(rows), disk: diskByOwner ? diskByOwner.get(ownerId) ?? [] : null, target,
          children: order.sort(rows.map((process): MachineNode => ({id: `${id}:${process.process_id}`, kind: "process", label: process.state.kind === "running" ? process.command : process.state.command_line || process.command, detail: `${process.pid === 0 ? "PID —" : `PID ${process.pid}`} · age ${Math.floor(process.age_ms / 1000)}s`, sinceMs: process.sampled_at_ms - process.age_ms, state: processState(process), rows: measured([process]), disk: diskByProcess ? diskByProcess.get(process.process_id) ?? [] : null, children: [], target, process}))) }
      }))
      for (const launch of execs[id] ?? []) {
        if (launch.state.kind !== "queued") continue
        const owner = launch.owner, ownerId = `${id}:${owner.kind}:${owner.id}`
        const target = {kernel: kernel.id, room: entry.room.id, owner}
        const command: MachineNode = {id: `${id}:${launch.exec_id}`, kind: "process", label: launch.command_line, state: `Waiting — ${launch.state.wait.reason} limit`, rows: known ? [] : null, children: [], target, launch, sinceMs: now === null ? null : now - launch.age_ms}
        const index = children.findIndex(child => child.id === ownerId)
        if (index >= 0) {
          const previous = children[index]!, nested = order.sort([...previous.children, command])
          children[index] = {...previous, children: nested, state: aggregateState(previous.rows, nested.reduce((sum, node) => sum + queuedLaunches(node), 0))}
        } else children.push({id: ownerId, kind: "owner", label: owner.kind === "agent" ? agentsById.get(owner.id)?.name ?? "Agent" : "Terminal", state: "1 waiting", rows: known ? [] : null, children: [command], target})
      }
      return {id, kind: "room" as const, label: `${project.name} / ${entry.room.title}`, sinceMs: entry.room.createdAtMs, state: aggregateState(observed ?? null, children.reduce((sum, node) => sum + queuedLaunches(node), 0)), disk: known ? occupancy : null, rows: known && observed !== undefined ? totalRows(children) : null, children: order.sort(children)}
    })))
    const removable = kernelRemovable(kernel)
    const screenNeedsUpdate = kernelTooOldForUiSurface(kernel)
    const node: MachineNode = {id: `kernel:${kernel.id}`, kind: "kernel", kernelId: kernel.id, label: kernel.name, ...removable ? {removable, detail: kernelLastSeenText(kernel.heartbeatAt ?? kernel.lastSeenAt, Date.now())} : {}, ...screenNeedsUpdate ? {screenNeedsUpdate} : {}, status: outlineKernelStatus(kernel), state: kernel.connectivityLabel, disk: known ? totalDisk(rooms) : null, rows: known ? totalRows(rooms) : null, children: [...rooms, ...remoteProcessSections(kernel, samples, now, known, order)]}
    const physicalId = kernels.byId[kernel.id]?.machineId
    const hostId = identity?.(kernel.id, physicalId)
    const machineId = order.machineId([...(hostId ? [hostId] : []), ...(physicalId ? [physicalId] : []), `machine:${kernel.id}`])
    let group = machines.get(machineId)
    if (!group) { group = []; machines.set(machineId, group) }
    group.push(node)
  }
  return order.sort([...machines].map(([id, children]): MachineNode => {
    const orderedChildren = order.sort(children)
    const taggedChildren = orderedChildren.length > 1
      ? orderedChildren.map(child => {
          if (child.kind !== "kernel" || !child.kernelId) return child
          const outlineKernel = outlineByNodeId.get(child.id)
          const split = splitMachineName(child.label)
          // Same-computer kernel disambiguators belong on flat pickers/lists; under this computer row,
          // each instance already carries its short kernel ID in detail, so keep the instance name unchanged.
          const label = split.suffix && !(outlineKernel?.machineName?.endsWith(split.suffix)) ? split.base : child.label
          return { ...child, label, detail: [shortKernelId(child.kernelId), child.detail].filter(Boolean).join(" · ") }
        })
      : orderedChildren
    const first = taggedChildren[0], kernel = first ? outlineByNodeId.get(first.id) : undefined
    // A machine is as reachable as its most reachable kernel.
    const summary = aggregateMachineStatus(taggedChildren)
    return {id, kind: "machine", label: kernel?.machineName ?? kernel?.name ?? "Machine", ...summary, disk: taggedChildren.length ? totalDisk(taggedChildren) : null, rows: taggedChildren.length ? totalRows(taggedChildren) : null, children: taggedChildren}
  }))
}

/** The machine and descendants leading to this command. */
export function findProcessPath(node: MachineNode, processId: string): readonly MachineNode[] | undefined {
  if (node.process?.process_id === processId) return [node]
  for (const child of node.children) {
    const path = findProcessPath(child, processId)
    if (path) return [node, ...path]
  }
  return undefined
}
