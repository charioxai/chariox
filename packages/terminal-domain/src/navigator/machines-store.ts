// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The machines store: which machines are online, reconnecting or offline, exactly as one connected kernel reports them.
// The kernel owns this state (it knows who its relay lists now and when each machine was last seen); the page only renders it.
import type { KernelId } from "../platform/kernel-link.js"
import type { KernelRequest } from "../platform/kernel-link.js"
import type { KernelsState } from "./kernels-store.js"

/** `reconnecting`: the machine dropped less than ten minutes ago. A machine gone longer is offline and is only in `offline`. */
export type ListedMachinePresence = "online" | "reconnecting"

export interface OfflineMachine {
  readonly machineId: string
  readonly name: string
  readonly lastSeenMs: number
  /**
   * The directory the machine belongs to (protocol 1012: its kernel record's Cloud directory); null for a machine of a private
   * relay. The account's membership decides only for a directory machine (`offlineMachines`).
   */
  readonly directory: string | null
}

/** A machine an earlier source listed and the current one has not settled: since when, and the directory it belongs to. */
export interface CarriedMachine {
  readonly since: number
  readonly directory: string | null
}

export type MachinesState =
  /** No kernel has answered yet, so nothing is known: nothing is hidden because of it. */
  | { readonly phase: "unknown" }
  | {
    readonly phase: "known"
    /** The kernel that said so. */
    readonly from: KernelId
    /** When this page received the list (this client's clock): a heartbeat heard after it is newer than what it leaves out. */
    readonly at: number
    /** The Cloud directory that kernel's list reads (its active Cloud profile); null on a private relay. */
    readonly directory: string | null
    readonly listed: Readonly<Record<string, ListedMachinePresence>>
    /** The source's offline machines, most recently seen first. */
    readonly offline: readonly OfflineMachine[]
    /** The directory of each listed machine. */
    readonly directories: Readonly<Record<string, string | null>>
    /** Each live kernel of a listed machine, with the protocol it registered with at the relay: null when it registered none. */
    readonly protocols: ReadonlyMap<KernelId, number | null>
    /** Each reported machine's display name (online and offline), keyed by machine id. */
    readonly names: Readonly<Record<string, string>>
    /** Previous display names observed for a machine before it changed in a later list. */
    readonly renamedFrom: Readonly<Record<string, readonly string[]>>
    /** The display name immediately before the latest inventory changed a machine's name. */
    readonly transitionedFrom: Readonly<Record<string, string>>
    /** Each online kernel's machine display name from the latest remote-machine inventory. */
    readonly kernelNames: ReadonlyMap<KernelId, string>
    /** The display name immediately before the latest inventory changed a kernel's machine name. */
    readonly kernelTransitionedFrom: ReadonlyMap<KernelId, string>
    /**
     * The machines whose live kernels the list names: online, with their kernels. A reconnecting machine has none listed (the
     * kernel lost it a moment ago), so its list says nothing of which of its kernels run.
     */
    readonly inventoried: ReadonlySet<string>
    /**
     * Machines an earlier source listed that this one has not confirmed, since the source changed: they are Reconnecting (in
     * `listed`) until the reconnecting window ends, then Offline. A source that lists one, or lists it offline, settles it.
     */
    readonly carried: Readonly<Record<string, CarriedMachine>>
    /**
     * Carried machines whose reconnecting window ended unconfirmed: Offline, kept across later lists until a source lists them
     * (online or offline) or their own directory drops them.
     */
    readonly carriedOffline: readonly OfflineMachine[]
    /** The kernel answered with its last list while it renews it; the renewed list follows as `remote_machines_changed`. */
    readonly renewing: boolean
  }

export const noMachines: MachinesState = { phase: "unknown" }
const EMPTY_PROTOCOLS: ReadonlyMap<KernelId, number | null> = new Map()

export const listMachinesRequest = (): KernelRequest => ({ ListRemoteMachines: null })
export const forgetMachineRequest = (machineId: string): KernelRequest => ({ ForgetRemoteMachine: { machine_ref: machineId } })
export const approveMachineRequest = (machineId: string, options?: { readonly forgottenOnly?: boolean }): KernelRequest =>
  ({ ApproveRemoteMachine: { machine_ref: machineId, ...(options?.forgottenOnly ? { forgotten_only: true } : {}) } })

export interface MachinesPayload {
  readonly machines: readonly { readonly machine_id: string; readonly display_name?: string | null; readonly machine_alias?: string | null; readonly presence: ListedMachinePresence; readonly kernels?: readonly { readonly kernel_id: string; readonly local_protocol?: number | null }[]; readonly directory?: string | null }[]
  readonly offline_machines: readonly { readonly machine_id: string; readonly display_name: string; readonly last_seen_ms: number; readonly directory?: string | null }[]
  /** Only a `ListRemoteMachines` answer says it; an event is always the renewed list. */
  readonly renewing?: boolean
  /** The Cloud directory the answering kernel's list reads; absent on a private relay. */
  readonly directory?: string | null
}

const isListed = (machine: unknown): machine is MachinesPayload["machines"][number] => {
  const value = machine as { machine_id?: unknown; presence?: unknown; kernels?: unknown } | null
  return typeof value?.machine_id === "string" && (value.presence === "online" || value.presence === "reconnecting")
    && (value.kernels === undefined || Array.isArray(value.kernels) && value.kernels.every(kernel => typeof (kernel as { kernel_id?: unknown } | null)?.kernel_id === "string"))
}
const isOffline = (machine: unknown): machine is MachinesPayload["offline_machines"][number] => {
  const value = machine as { machine_id?: unknown; display_name?: unknown; last_seen_ms?: unknown } | null
  return typeof value?.machine_id === "string" && typeof value.display_name === "string" && typeof value.last_seen_ms === "number"
}

/** The machines a `ListRemoteMachines` reply or a `remote_machines_changed` event carries; null when it is not that shape. */
export function readMachines(value: unknown): MachinesPayload | null {
  const payload = value as { machines?: unknown; offline_machines?: unknown } | null
  if (!payload || !Array.isArray(payload.machines) || !Array.isArray(payload.offline_machines)) return null
  if (!payload.machines.every(isListed) || !payload.offline_machines.every(isOffline)) return null
  return payload as MachinesPayload
}

/** How long a machine nobody confirms stays Reconnecting: the kernel's own window (machine_presence.rs). */
export const machineReconnectingWindowMs = 10 * 60_000

/**
 * The list a kernel answered. `previous` is what the page showed: when the list comes from another kernel than before, every
 * machine it listed that this answer neither lists nor calls offline is carried, Reconnecting from `now`, so a change of source
 * never makes a machine vanish (the new source may not have seen it yet). `sourceMachineId` is the answering kernel's own machine.
 */
export function applyMachines(from: KernelId, payload: MachinesPayload, previous: MachinesState = noMachines, now = Date.now(), sourceMachineId: string | null = null): MachinesState {
  // The answering kernel itself confirms its machine is up, even if it has no siblings.
  const settled = new Set([...payload.machines.map(machine => machine.machine_id), ...payload.offline_machines.map(machine => machine.machine_id), ...sourceMachineId ? [sourceMachineId] : []])
  const earlier: Record<string, CarriedMachine> = previous.phase !== "known" ? {}
    : { ...previous.from === from ? {} : Object.fromEntries(Object.keys(previous.listed).map(id => [id, { since: now, directory: previous.directories[id] ?? null }])), ...previous.carried }
  const carried = Object.fromEntries(Object.entries(earlier).filter(([id]) => !settled.has(id)))
  const names: Record<string, string> = {}
  const kernelNames = new Map<KernelId, string>()
  for (const machine of payload.offline_machines) {
    const label = machine.display_name.trim()
    if (label) names[machine.machine_id] = label
  }
  for (const machine of payload.machines) {
    const label = (typeof machine.machine_alias === "string" && machine.machine_alias.trim())
      || (typeof machine.display_name === "string" && machine.display_name.trim())
      || ""
    if (!label) continue
    const machineKernels = machine.kernels ?? []
    // The source omits itself from its list. A lone sibling on its own computer
    // cannot inherit the computer label, which may belong to the source.
    if (machineKernels.length === 1 && machine.machine_id !== sourceMachineId) {
      // Keep a live kernel's name keyed only to its own kernel ID so a stopped sibling on the same computer never inherits it.
      kernelNames.set(machineKernels[0]!.kernel_id as KernelId, label)
    } else if (machineKernels.length === 0) {
      names[machine.machine_id] = label
    }
  }
  const previousNames = previous.phase === "known" ? previous.names : {}
  const previousKernelNames = previous.phase === "known" ? previous.kernelNames : new Map<KernelId, string>()
  const previousRenamedFrom = previous.phase === "known" ? previous.renamedFrom : {}
  const renamedFrom: Record<string, readonly string[]> = { ...previousRenamedFrom }
  const transitionedFrom: Record<string, string> = {}
  for (const [machineId, label] of Object.entries(names)) {
    const prior = previousNames[machineId]
    if (prior && prior !== label) {
      transitionedFrom[machineId] = prior
      const seen = new Set<string>(renamedFrom[machineId] ?? [])
      seen.add(prior)
      seen.delete(label)
      renamedFrom[machineId] = [...seen]
    }
  }
  const kernelTransitionedFrom = new Map<KernelId, string>()
  for (const [kernelId, label] of kernelNames.entries()) {
    const prior = previousKernelNames.get(kernelId)
    if (prior && prior !== label) kernelTransitionedFrom.set(kernelId, prior)
  }
  return {
    phase: "known",
    from,
    at: now,
    directory: typeof payload.directory === "string" ? payload.directory : null,
    carried,
    carriedOffline: previous.phase === "known" ? previous.carriedOffline.filter(machine => !settled.has(machine.machineId)) : [],
    listed: { ...Object.fromEntries(Object.keys(carried).map(id => [id, "reconnecting" as const])), ...Object.fromEntries(payload.machines.map(machine => [machine.machine_id, machine.presence])) },
    directories: { ...Object.fromEntries(Object.entries(carried).map(([id, machine]) => [id, machine.directory])), ...Object.fromEntries(payload.machines.map(machine => [machine.machine_id, machine.directory ?? null])) },
    offline: payload.offline_machines.map(machine => ({ machineId: machine.machine_id, name: machine.display_name, lastSeenMs: machine.last_seen_ms, directory: machine.directory ?? null })),
    protocols: new Map(payload.machines.flatMap(machine => machine.kernels ?? []).map(kernel => [kernel.kernel_id as KernelId, typeof kernel.local_protocol === "number" ? kernel.local_protocol : null])),
    names,
    renamedFrom,
    transitionedFrom,
    kernelNames,
    kernelTransitionedFrom,
    inventoried: new Set(payload.machines.filter(machine => machine.presence === "online" && machine.kernels?.length).map(machine => machine.machine_id)),
    renewing: payload.renewing === true,
  }
}

/** The display name reported in the machine list for one kernel or its physical machine; null when unreported. */
export function machineDisplayName(state: MachinesState, kernelId: KernelId, machineId?: string | null): string | null {
  if (state.phase !== "known") return null
  const explicit = state.kernelNames.get(kernelId)
  if (explicit !== undefined) return explicit
  if (machineId && state.inventoried.has(machineId)) return null
  return machineId ? state.names[machineId] ?? null : null
}

/** The immediately prior display name when the latest inventory observed a name transition for this kernel/machine; null when unchanged. */
export function machineTransitionedFrom(state: MachinesState, kernelId: KernelId, machineId?: string | null): string | null {
  if (state.phase !== "known") return null
  const explicit = state.kernelTransitionedFrom.get(kernelId)
  if (explicit !== undefined) return explicit
  if (state.kernelNames.has(kernelId) || (machineId && state.inventoried.has(machineId))) return null
  return machineId ? state.transitionedFrom[machineId] ?? null : null
}

/** The protocol of each live kernel the answering kernel lists; empty until one has answered. */
export function machineKernelProtocols(state: MachinesState): ReadonlyMap<KernelId, number | null> {
  return state.phase === "known" ? state.protocols : EMPTY_PROTOCOLS
}

/** What the kernel that answered says of one machine: listed (online or reconnecting), or not listed (offline, removed or never seen). */
export function machinePresence(state: MachinesState, machineId: string | null | undefined): ListedMachinePresence | "unlisted" | "unknown" {
  if (state.phase === "unknown" || !machineId) return "unknown"
  return state.listed[machineId] ?? "unlisted"
}

/**
 * What the list says of one kernel of a machine it lists: `running` when it names the kernel among the machine's live kernels,
 * `stopped` when the machine is online with its live kernels and this one is not among them (a dead record of a running machine),
 * `unknown` when the list cannot say: a reconnecting machine names no kernels, so their absence proves nothing, and a carried
 * machine's kernels are not known to this source until it lists the machine again.
 */
export function machineKernelMembership(state: MachinesState, machineId: string, kernelId: KernelId): "running" | "stopped" | "unknown" {
  if (state.phase !== "known" || machineId in state.carried || !state.inventoried.has(machineId)) return "unknown"
  return state.protocols.has(kernelId) ? "running" : "stopped"
}

/**
 * The source of the list changed (or went away) while `machineId` was shown: it stays, Reconnecting, until a source settles it.
 * `directory` is the directory it belongs to, as far as the page knows it.
 */
export function carryMachine(state: MachinesState, machineId: string | null, directory: string | null, now: number): MachinesState {
  if (state.phase !== "known" || !machineId || machineId in state.carried || state.offline.some(machine => machine.machineId === machineId) || state.carriedOffline.some(machine => machine.machineId === machineId)) return state
  return {
    ...state,
    carried: { ...state.carried, [machineId]: { since: now, directory: state.directories[machineId] ?? directory } },
    listed: { ...state.listed, [machineId]: state.listed[machineId] ?? "reconnecting" },
    directories: { ...state.directories, [machineId]: state.directories[machineId] ?? directory },
  }
}

/** The kernel removed `machineId`: it leaves the page's list at once, carried and carried-Offline entries included. */
export function withoutMachine(state: MachinesState, machineId: string): MachinesState {
  if (state.phase !== "known") return state
  const others = <T>(record: Readonly<Record<string, T>>) => Object.fromEntries(Object.entries(record).filter(([id]) => id !== machineId))
  return {
    ...state,
    listed: others(state.listed),
    directories: others(state.directories),
    names: others(state.names),
    renamedFrom: others(state.renamedFrom),
    transitionedFrom: others(state.transitionedFrom),
    carried: others(state.carried),
    offline: state.offline.filter(machine => machine.machineId !== machineId),
    carriedOffline: state.carriedOffline.filter(machine => machine.machineId !== machineId),
  }
}

/** Carried machines whose reconnecting window has ended are Offline, last seen when they were carried. */
export function expireCarried(state: MachinesState, now: number): MachinesState {
  if (state.phase !== "known") return state
  const expired = Object.entries(state.carried).filter(([, machine]) => now - machine.since >= machineReconnectingWindowMs)
  if (expired.length === 0) return state
  const gone = new Set(expired.map(([id]) => id))
  return {
    ...state,
    carried: Object.fromEntries(Object.entries(state.carried).filter(([id]) => !gone.has(id))),
    listed: Object.fromEntries(Object.entries(state.listed).filter(([id]) => !gone.has(id))),
    carriedOffline: [...expired.map(([machineId, machine]) => ({ machineId, name: "", lastSeenMs: machine.since, directory: machine.directory })), ...state.carriedOffline],
  }
}

/** When the next carried machine's reconnecting window ends; null when none is carried. */
export function nextCarriedExpiry(state: MachinesState): number | null {
  if (state.phase !== "known") return null
  const since = Object.values(state.carried).map(machine => machine.since)
  return since.length ? Math.min(...since) + machineReconnectingWindowMs : null
}

/** Machines with a direct ready link: one kernel proves its machine is up, not that its other kernels run. */
export function onlineMachineIds(kernels: KernelsState): ReadonlySet<string> {
  return new Set(kernels.order.flatMap(id => {
    const kernel = kernels.byId[id]
    return kernel?.link?.state === "ready" && kernel.machineId ? [kernel.machineId] : []
  }))
}

/**
 * The machines the Offline group shows, most recently seen first. A machine belongs to its directory or transport. The account's
 * membership decides only for a machine of the directory the page reads: the answering kernel's own Cloud directory, when Cloud
 * issued that kernel (Cloud names each kernel's machine). Such a machine is shown while the account still links a kernel on it
 * (Remove unlinks them first, so a kernel that still remembers the machine cannot bring it back). For a machine of another
 * directory, of a private relay, or any machine when the page reads a self-hosted directory, the kernel's word stands.
 */
export function offlineMachines(state: MachinesState, kernels: KernelsState): readonly OfflineMachine[] {
  if (state.phase !== "known") return []
  const membership = state.directory !== null && kernels.byId[state.from]?.issuer === "cloud" ? state.directory : null
  const linked = new Set(kernels.order.flatMap(id => kernels.byId[id]?.machineId ?? []))
  const online = onlineMachineIds(kernels)
  return [...state.offline, ...state.carriedOffline]
    .filter(machine => !online.has(machine.machineId) && !(machine.machineId in state.listed))
    .filter(machine => membership === null || machine.directory !== membership || linked.has(machine.machineId))
    .sort((a, b) => b.lastSeenMs - a.lastSeenMs || a.name.localeCompare(b.name) || a.machineId.localeCompare(b.machineId))
}
