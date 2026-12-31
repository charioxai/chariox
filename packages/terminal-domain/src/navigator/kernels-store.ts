// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The `kernels` store: every kernel this client may reach, with what the
// control plane says (presence) and what the connection says (link status).
// Kernels are independent; one kernel's state never depends on another's.
import type { KernelEntry, KernelPresence } from "../control-plane/control-plane.js"
import type { KernelId, KernelLinkStatus, RelayTokenIssuer } from "../platform/kernel-link.js"
import { webMinimumKernelProtocol } from "@chariox/kernel-transport/kernel-protocol-minimum"
import { isKernelTargetAwayMessage } from "@chariox/kernel-transport/kernel-target-away"
import { connectionGraceMs, connectionOfflineAttempts, connectionOfflineMs, lastKnownKernelMs } from "../platform/kernel-health-policy.js"
import { machineDisplayName, machineKernelMembership, machinePresence, machineTransitionedFrom, onlineMachineIds, type ListedMachinePresence, type MachinesState } from "./machines-store.js"
export { connectionGraceMs, connectionOfflineAttempts, connectionOfflineMs, lastKnownKernelMs } from "../platform/kernel-health-policy.js"

/**
 * What the connected kernel that lists machines says of this kernel's machine. `unlisted`: it is offline, removed or never
 * seen, so no list or picker offers it. `stopped`: the machine is up, but its list does not name this kernel among the ones it
 * runs (a dead record of a running machine): the Machines window shows it under that machine, no picker offers it.
 * `unknown`: no kernel has answered yet, or this kernel names no machine.
 */
export type KernelMachinePresence = ListedMachinePresence | "stopped" | "unlisted" | "unknown"

export type KernelConnectivity =
  /** Remembered from an earlier visit; nothing has been heard in this page yet, so it is neither reachable nor offline. */
  | { readonly state: "unknown" }
  | { readonly state: "offline" }
  | { readonly state: "connecting" }
  | { readonly state: "connected"; readonly protocol: number | null }
  | { readonly state: "reconnecting"; readonly reason: string; readonly since?: number }
  | { readonly state: "unreachable"; readonly reason: string }
  | { readonly state: "access-expired"; readonly issuer: RelayTokenIssuer }
  | { readonly state: "needs-update"; readonly protocol: number | null }

export interface KernelItem {
  readonly id: KernelId
  readonly name: string
  /** The person renamed this machine (rows 1032 / 1625): the name shows at once, and until the directory says it too, older names are not shown again. */
  readonly renamed?: { readonly to: string; readonly from: readonly string[]; readonly fromMachine?: readonly string[] }
  readonly shared?: true
  readonly stale?: true
  readonly machineId?: string | null
  readonly machineName: string | null
  /** Undisambiguated machine base name, so raw kernel/relay reports never strip directory clash suffixes. */
  readonly rawMachineName?: string | null
  /** Undisambiguated display base name when the directory omitted machineName (e.g. self-hosted pairing). */
  readonly rawDisplayName?: string | null
  /** Short machine ID ending supplied by the directory when multiple machines share a name. */
  readonly directorySuffix?: string | null
  /** Secondary kernel ordinal on the same physical machine (e.g. "-2"). */
  readonly kernelOrdinal?: string | null
  /** True when `name` tracks the machine's displayed name rather than a distinct per-kernel alias. */
  readonly nameTracksMachine?: boolean
  readonly issuer: RelayTokenIssuer
  readonly presence: KernelPresence
  readonly machinePresence: KernelMachinePresence
  readonly link: KernelLinkStatus | null
  readonly lastSeenAt: number | null
  /** Directory evidence is separate from a local successful connection. */
  readonly heartbeatAt: number | null
  /** When this page received `heartbeatAt` as a newer heartbeat (this client's clock); a machine list received before it is older evidence. */
  readonly heardAt: number | null
  /** The sole display status, advanced by the Navigator rather than by individual views. */
  readonly connectivity: KernelConnectivity
  readonly failedSince: number | null
  readonly failedAttempts: number
  /** When the link stopped being ready after it had been; null while it is ready or never was. */
  readonly droppedAt: number | null
  /** Last confirmed kernel protocol version (kept across reloads/reconnects until a new link answers). */
  readonly lastProtocol?: number | null
}

export interface KernelsState {
  readonly order: readonly KernelId[]
  readonly byId: Readonly<Record<string, KernelItem>>
}

export const noKernels: KernelsState = { order: [], byId: {} }

/**
 * The one value a kernel's presence is read from: by the agent rows and panes that say a kernel is offline, and later by a Cloud or
 * relay presence event source. `checking` is a remembered or not-yet-answered kernel that nothing certain has been heard of.
 */
export interface KernelPresenceValue {
  readonly kernelId: KernelId
  readonly state: "online" | "offline" | "degraded" | "checking"
  /** When this state began, as far as this client knows. */
  readonly since: number | null
}

export function kernelPresenceValue(kernel: DerivableKernel & Pick<KernelItem, "id" | "droppedAt" | "lastSeenAt"> & Partial<Pick<KernelItem, "failedSince">>): KernelPresenceValue {
  // A pure mapping of the one display derivation, so a dot and an agent can never disagree about the same kernel.
  const connectivity = kernelConnectivity(kernel)
  const since = (...at: readonly (number | null | undefined)[]) => at.find(value => value !== null && value !== undefined) ?? null
  switch (connectivity.state) {
    case "offline": case "unreachable": return { kernelId: kernel.id, state: "offline", since: since(kernel.failedSince, kernel.droppedAt, kernel.lastSeenAt) }
    case "reconnecting": return { kernelId: kernel.id, state: "degraded", since: since(connectivity.since ?? null, kernel.failedSince, kernel.droppedAt) }
    case "unknown": case "connecting": return { kernelId: kernel.id, state: "checking", since: null }
    // The kernel answered, or the person must act on it (sign in, update): none of these is a machine that is down.
    // A local-UI session whose Chariox restarted can no longer observe live agents, so it reports offline to clear stale Working state.
    case "access-expired": return connectivity.issuer === "local"
      ? { kernelId: kernel.id, state: "offline", since: since(kernel.failedSince, kernel.droppedAt, kernel.lastSeenAt) }
      : { kernelId: kernel.id, state: "online", since: kernel.lastSeenAt }
    case "connected": case "needs-update": return { kernelId: kernel.id, state: "online", since: kernel.lastSeenAt }
  }
}

/**
 * What a page that has just loaded may say of a remembered kernel before anything is heard: the last known "offline" stands
 * (red from the first paint, until the directory says otherwise), a recent "online" stands, and an "online" older than the
 * presence window is only "unknown", which reads as checking.
 */
export function rememberedPresence(entry: { readonly lastPresence?: "online" | "offline"; readonly presenceAt?: number }, now: number): KernelPresence {
  if (entry.lastPresence === "offline") return "offline"
  if (entry.lastPresence === "online" && entry.presenceAt !== undefined && now - entry.presenceAt >= 0 && now - entry.presenceAt < lastKnownKernelMs) return "online"
  return "unknown"
}

/**
 * A kernel the last page remembered starts out "unknown" before the directory is read. If the directory then says it is offline
 * and this page has never had a link status for it, nothing will ever try it (a dormant row is not opened) or fail it, so it would
 * stay unsettled for ever; the directory's word is all there is to go on.
 */
const untriedAndOffline = (previous: KernelItem, entry: KernelEntry) => entry.presence === "offline" && (previous.connectivity.state === "connecting" || previous.connectivity.state === "unknown") && previous.link === null && previous.failedSince === null

/**
 * Cloud lists a kernel online that this page last heard offline: it started again, so whatever failed meanwhile says nothing of the path now.
 * A link that is ready needs nothing, and an expired relay access is not mended by a kernel coming back.
 */
export const kernelCameBack = (previous: KernelItem | undefined, entry: Pick<KernelEntry, "presence">) =>
  previous !== undefined && previous.presence === "offline" && entry.presence !== "offline" && previous.link?.state !== "ready" && previous.connectivity.state !== "access-expired"

/**
 * What the last page's machine list confirmed stopped, with the heartbeat it was evaluated against: the verdict stands on the new page
 * until a newer heartbeat (`applyDirectory`), a list naming the kernel or its ready link (`applyMachinePresence`) ends it.
 */
export function withRememberedStops(state: KernelsState, stops: ReadonlyMap<KernelId, number | null>): KernelsState {
  const byId = { ...state.byId }
  for (const [id, heartbeatAt] of stops) if (byId[id]) byId[id] = { ...byId[id]!, machinePresence: "stopped", heartbeatAt }
  return { ...state, byId }
}

const MINIMUM_ID_SUFFIX_CHARS = 4
const DIRECTORY_SUFFIX_RE = /^(.+?) \(([0-9A-Z]{4,})\)$/
const KERNEL_ORDINAL_RE = /^(.+?)(-[2-9]\d*)$/

/** Shortest uppercase alphanumeric tail of each ID (at least 4 chars) that distinguishes colliding entries and avoids reserved suffixes. */
function distinctIdSuffixes(ids: readonly string[], reserved: ReadonlySet<string> = new Set()): ReadonlyMap<string, string> {
  const tails = ids.map(id => ({ id, digits: id.replace(/[^0-9a-zA-Z]/g, "").toUpperCase() }))
  const longest = Math.max(...tails.map(tail => tail.digits.length))
  for (let length = MINIMUM_ID_SUFFIX_CHARS; length <= longest; length += 1) {
    const candidates = tails.map(tail => tail.digits.slice(-length))
    if (new Set(candidates).size === tails.length && candidates.every(candidate => !reserved.has(candidate))) {
      return new Map(tails.map((tail, index) => [tail.id, candidates[index]!]))
    }
  }
  return new Map(tails.map(tail => [tail.id, tail.digits]))
}

function splitDirectorySuffix(label: string): { readonly stem: string; readonly suffix: string | null } {
  const match = DIRECTORY_SUFFIX_RE.exec(label)
  return match ? { stem: match[1]!.trim(), suffix: match[2]! } : { stem: label, suffix: null }
}

function formatMachineDisplayName(base: string, ordinal: string | null | undefined, suffix: string | null | undefined): string {
  return `${base}${ordinal ?? ""}${suffix ? ` (${suffix})` : ""}`
}

/**
 * The one place that turns each machine's base name into what the page shows, online and offline alike:
 * machines on different computers keep their computer-level ending (preserving Cloud's ending when complete),
 * running kernels that still share a displayed name (including two on one computer) get distinct kernel endings
 * without changing their computer's `machineName`, and a name that exists once stands alone.
 */
function disambiguateMachineNames(state: KernelsState): KernelsState {
  const baseOf = (item: KernelItem) => (item.rawMachineName ?? item.rawDisplayName ?? item.name).trim()
  // Cloud machines carry machineId and always participate (online and offline alike).
  // Paired/self-hosted kernels without machineId participate once they have actually answered
  // (keeping unreached stale enrollment namesakes collapsible by listedKernels).
  const isDisambiguatedPeer = (item: KernelItem) => Boolean(item.machineId) || item.lastSeenAt !== null || item.connectivity.state === "connected"
  // Running-kernel disambiguation excludes offline/stopped siblings on the same computer so one live kernel stands alone.
  const isRunningPeer = (item: KernelItem) =>
    isDisambiguatedPeer(item)
    && kernelMachineIsUp(item)
    && item.machinePresence !== "stopped"
    && item.connectivity.state !== "offline"

  // Pass 1: computer-level disambiguation (preserves Cloud endings and "-2" ordinals).
  const idsByBase = new Map<string, Set<string>>()
  const directorySuffixByIdentity = new Map<string, string>()
  for (const id of state.order) {
    const item = state.byId[id]
    if (!item || !isDisambiguatedPeer(item)) continue
    const base = baseOf(item)
    if (!base) continue
    if (item.machineName !== null && !item.rawMachineName) continue
    const identityKey = item.machineId ?? item.id
    let ids = idsByBase.get(base)
    if (!ids) { ids = new Set(); idsByBase.set(base, ids) }
    ids.add(identityKey)
    if (item.directorySuffix && !directorySuffixByIdentity.has(identityKey)) {
      directorySuffixByIdentity.set(identityKey, item.directorySuffix)
    }
  }
  const clashSuffixes = new Map<string, ReadonlyMap<string, string>>()
  for (const [base, ids] of idsByBase) {
    if (ids.size <= 1) continue
    const list = [...ids]
    const dirEntries = list.map(identityKey => [identityKey, directorySuffixByIdentity.get(identityKey)] as const)
    const dirSuffixes = dirEntries.map(([, suffix]) => suffix).filter((suffix): suffix is string => Boolean(suffix))
    if (dirSuffixes.length === list.length && new Set(dirSuffixes).size === list.length) {
      clashSuffixes.set(base, new Map(dirEntries as readonly (readonly [string, string])[]))
    } else {
      clashSuffixes.set(base, distinctIdSuffixes(list))
    }
  }

  type Pass1Row = {
    readonly item: KernelItem
    readonly hasMachine: boolean
    readonly base: string
    readonly computerSuffix: string | null
    readonly nextMachineName: string | null
    readonly pass1Name: string
    readonly nextRawDisplayName: string | null | undefined
  }
  const pass1ById = new Map<KernelId, Pass1Row>()
  const runningByDisplayName = new Map<string, KernelId[]>()
  for (const id of state.order) {
    const item = state.byId[id]
    if (!item || !isDisambiguatedPeer(item)) continue
    const base = baseOf(item)
    if (!base) continue
    if (item.machineName !== null && !item.rawMachineName) continue
    const identityKey = item.machineId ?? item.id
    const computerSuffix = clashSuffixes.get(base)?.get(identityKey) ?? null
    const hasMachine = item.rawMachineName != null
    const nextMachineName = hasMachine ? formatMachineDisplayName(base, item.kernelOrdinal, computerSuffix) : item.machineName
    const pass1Name = hasMachine
      ? (item.nameTracksMachine ? nextMachineName! : (item.rawDisplayName ?? item.name))
      : formatMachineDisplayName(base, null, computerSuffix)
    const nextRawDisplayName = !hasMachine
      ? (item.rawDisplayName ?? base)
      : (!item.nameTracksMachine ? (item.rawDisplayName ?? item.name) : item.rawDisplayName)
    pass1ById.set(id, { item, hasMachine, base, computerSuffix, nextMachineName, pass1Name, nextRawDisplayName })
    if (isRunningPeer(item)) {
      const key = sameName(pass1Name)
      let members = runningByDisplayName.get(key)
      if (!members) { members = []; runningByDisplayName.set(key, members) }
      members.push(id)
    }
  }

  // Pass 2: running kernels whose Pass-1 display names still collide (such as two on one computer
  // given the same name) get distinct kernel-ID endings while leaving `machineName` untouched.
  const kernelDisambiguatedName = new Map<KernelId, string>()
  for (const members of runningByDisplayName.values()) {
    if (members.length <= 1) continue
    const firstRow = pass1ById.get(members[0]!)!
    const strippedSuffix = firstRow.computerSuffix && firstRow.pass1Name.endsWith(` (${firstRow.computerSuffix})`)
      ? ` (${firstRow.computerSuffix})`
      : null
    const stemOf = (row: Pass1Row) => strippedSuffix && row.pass1Name.endsWith(strippedSuffix)
      ? row.pass1Name.slice(0, -strippedSuffix.length)
      : row.pass1Name
    const stemKey = sameName(stemOf(firstRow))
    const memberSet = new Set<KernelId>(members)
    const reserved = new Set<string>()
    for (const [otherId, otherRow] of pass1ById) {
      if (memberSet.has(otherId) || !isRunningPeer(otherRow.item)) continue
      const split = splitDirectorySuffix(otherRow.pass1Name)
      if (split.suffix && sameName(split.stem) === stemKey) reserved.add(split.suffix)
    }
    const suffixes = distinctIdSuffixes(members, reserved)
    for (const memberId of members) {
      const row = pass1ById.get(memberId)!
      kernelDisambiguatedName.set(memberId, formatMachineDisplayName(stemOf(row), null, suffixes.get(memberId)))
    }
  }

  let changed = false
  const byId: Record<string, KernelItem> = { ...state.byId }
  for (const id of state.order) {
    const row = pass1ById.get(id)
    if (!row) continue
    const { item, hasMachine, base, nextMachineName, pass1Name, nextRawDisplayName } = row
    const nextName = kernelDisambiguatedName.get(id) ?? pass1Name
    const tracksBase = !hasMachine || item.nameTracksMachine
    const nextRenamed = item.renamed
      ? {
          to: nextName,
          from: item.renamed.from.filter(value => value !== nextName && value !== pass1Name && (!tracksBase || value !== base)),
          ...(item.renamed.fromMachine
            ? { fromMachine: item.renamed.fromMachine.filter(value => value !== nextMachineName && value !== base) }
            : {}),
        }
      : undefined
    const renamedChanged = Boolean(
      item.renamed && (
        item.renamed.to !== nextRenamed!.to
        || item.renamed.from.length !== nextRenamed!.from.length
        || (item.renamed.fromMachine?.length ?? 0) !== (nextRenamed!.fromMachine?.length ?? 0)
      ),
    )
    if (nextName === item.name && nextMachineName === item.machineName && nextRawDisplayName === item.rawDisplayName && !renamedChanged) continue
    changed = true
    byId[id] = {
      ...item,
      name: nextName,
      machineName: nextMachineName,
      ...(nextRawDisplayName !== undefined ? { rawDisplayName: nextRawDisplayName } : {}),
      ...(nextRenamed ? { renamed: nextRenamed } : {}),
    }
  }
  return changed ? { ...state, byId } : state
}

function nextSuperseded(previous: readonly string[] | undefined, currents: readonly (string | null | undefined)[], to: string): readonly string[] {
  const seen = new Set<string>(previous ?? [])
  for (const current of currents) if (current && current !== to) seen.add(current)
  seen.delete(to)
  return [...seen]
}

/** The kernel took a new name: every list shows it now, ahead of the directory's own check-in, without renaming sibling kernels on the same computer. */
export function applyKernelRenamed(
  state: KernelsState,
  id: KernelId,
  to: string,
  options?: { readonly reset?: boolean },
): KernelsState {
  const trimmed = to.trim()
  if (!trimmed) return state
  const kernel = state.byId[id]
  if (!kernel) return state
  const hasSibling = Boolean(kernel.machineId)
    && state.order.some(otherId => otherId !== id && state.byId[otherId]?.machineId === kernel.machineId)
  const nextMachineName = hasSibling
    ? kernel.machineName
    : (kernel.machineName !== null || kernel.machineId ? trimmed : null)
  const currentDisplayBase = kernel.rawMachineName != null
    ? (kernel.nameTracksMachine ? `${kernel.rawMachineName}${kernel.kernelOrdinal ?? ""}` : (kernel.rawDisplayName ?? kernel.name))
    : (kernel.rawDisplayName ?? kernel.name)
  const changed = currentDisplayBase !== trimmed || kernel.machineName !== nextMachineName || Boolean(options?.reset && kernel.renamed)
  if (!changed) return state
  const from = options?.reset
    ? (kernel.name !== trimmed ? [kernel.name] : [])
    : nextSuperseded(kernel.renamed?.from, [kernel.name, kernel.rawDisplayName, kernel.nameTracksMachine ? kernel.rawMachineName : null], trimmed)
  const fromMachine = options?.reset
    ? []
    : nextSuperseded(kernel.renamed?.fromMachine, [kernel.machineName, kernel.rawMachineName], nextMachineName ?? trimmed)
  return disambiguateMachineNames({
    ...state,
    byId: {
      ...state.byId,
      [id]: {
        ...kernel,
        name: trimmed,
        machineName: nextMachineName,
        ...(hasSibling
          ? { nameTracksMachine: false, rawDisplayName: trimmed }
          : nextMachineName !== null
            ? { rawMachineName: trimmed, rawDisplayName: null, nameTracksMachine: true, kernelOrdinal: null }
            : { rawDisplayName: trimmed }),
        ...(from.length || fromMachine.length
          ? { renamed: { to: trimmed, from, ...(fromMachine.length ? { fromMachine } : {}) } }
          : { renamed: undefined }),
      },
    },
  })
}

/** Applies a machine name reported by a kernel's own status or machine list without overwriting distinct per-kernel display names. */
export function applyObservedMachineName(
  state: KernelsState,
  id: KernelId,
  reported: string,
  priorMachineNames: readonly string[] = [],
  options?: { readonly chosen?: boolean; readonly authoritative?: boolean },
): KernelsState {
  const trimmed = reported.trim()
  if (!trimmed) return state
  const item = state.byId[id]
  if (!item) return state
  if (options?.authoritative) {
    if (options.chosen === true && (
      item.machineName === null || item.nameTracksMachine || item.name === item.machineName
      || (item.machineId && state.order.some(other => other !== id && state.byId[other]?.machineId === item.machineId))
    )) {
      return applyKernelRenamed(state, id, trimmed)
    }
    if (options.chosen === false) {
      if (priorMachineNames.length > 0) {
        return applyKernelRenamed(state, id, trimmed, { reset: true })
      }
      // Initial report of an unchosen OS name must not clobber a Cloud-disambiguated ordinal (e.g. "host-2").
      return state
    }
  }
  const hadPriorRename = priorMachineNames.length > 0
  const machineNameKnown = item.machineName !== null
  if (!hadPriorRename && !machineNameKnown) {
    // Initial report for a kernel whose directory entry omitted machineName: do not clobber a distinct kernel display name.
    return state
  }
  const currentRaw = item.rawMachineName ?? item.machineName ?? item.rawDisplayName
  if (currentRaw === trimmed) return state
  const tracksMachine = Boolean(item.nameTracksMachine)
    || (machineNameKnown && item.name === item.machineName)
    || (!machineNameKnown && item.rawDisplayName != null && priorMachineNames.includes(item.rawDisplayName))
    || priorMachineNames.includes(item.name)
    || item.name === trimmed
  if (tracksMachine) {
    return applyKernelRenamed(state, id, trimmed)
  }
  if (!machineNameKnown) {
    return state
  }
  const fromMachine = nextSuperseded(item.renamed?.fromMachine, [item.machineName, currentRaw], trimmed)
  return disambiguateMachineNames({
    ...state,
    byId: {
      ...state.byId,
      [id]: {
        ...item,
        machineName: trimmed,
        rawMachineName: trimmed,
        renamed: { to: item.name, from: item.renamed?.from ?? [], ...(fromMachine.length ? { fromMachine } : {}) },
      },
    },
  })
}

/** Applies machine names reported by another connected kernel's `remote_machines_changed` / `ListRemoteMachines` without letting a stale list revert a newer rename. */
export function applyMachineNames(state: KernelsState, machines: MachinesState, acceptTransitions = false): KernelsState {
  if (machines.phase !== "known") return state
  const knownPerMachine = new Map<string, number>()
  for (const id of state.order) {
    const mid = state.byId[id]?.machineId
    if (mid) knownPerMachine.set(mid, (knownPerMachine.get(mid) ?? 0) + 1)
  }
  let next = state
  for (const id of state.order) {
    const item = next.byId[id]
    if (!item) continue
    const explicitKernelName = machines.kernelNames.get(id) ?? null
    if (explicitKernelName === null && item.machineId && (knownPerMachine.get(item.machineId) ?? 0) > 1) continue
    const reported = explicitKernelName ?? machineDisplayName(machines, id, item.machineId)
    if (!reported) continue
    const transitionedFrom = acceptTransitions ? machineTransitionedFrom(machines, id, item.machineId) : null
    const freshTransition = transitionedFrom !== null
      && transitionedFrom !== reported
      && (transitionedFrom === item.name || transitionedFrom === item.machineName || transitionedFrom === item.rawMachineName)
    // Cloud disambiguates offline machines that share a hostname (e.g. "mac (A1B2)" vs "mac (C3D4)");
    // ListRemoteMachines.offline_machines only carries the raw hostname, so never clobber an offline Cloud machineName without a live rename transition.
    const fromOfflineOnly = explicitKernelName === null && (!item.machineId || !(item.machineId in machines.listed))
    if (!freshTransition && fromOfflineOnly && item.issuer === "cloud" && item.presence === "offline" && item.machineName !== null) continue
    if (
      !freshTransition
      && item.renamed
      && (item.renamed.from.includes(reported) || item.renamed.fromMachine?.includes(reported))
    ) continue
    const priorNames = explicitKernelName !== null
      ? (transitionedFrom ? [transitionedFrom] : [])
      : (item.machineId ? machines.renamedFrom[item.machineId] ?? [] : [])
    next = applyObservedMachineName(next, id, reported, priorNames)
  }
  return next
}

/** Keep existing rows in place; append new identities in name order, independent of heartbeat arrival. */
export function applyDirectory(state: KernelsState, entries: readonly KernelEntry[], now = Date.now()): KernelsState {
  // Detect Cloud-disambiguated machine names ("ns3042610 (20A7)") across all directory entries (online and offline alike)
  // so raw kernel/relay reports matching the base name never overwrite the directory's distinct label.
  const splitEntries = entries.map(entry => {
    const label = entry.machineName?.trim() || null
    const split = label ? splitDirectorySuffix(label) : { stem: "", suffix: null }
    return { entry, label, stem: split.stem, suffix: split.suffix }
  })
  const stemsByMachine = new Map<string, Set<string>>()
  for (const row of splitEntries) {
    if (!row.entry.machineId || !row.stem) continue
    let stems = stemsByMachine.get(row.entry.machineId)
    if (!stems) { stems = new Set(); stemsByMachine.set(row.entry.machineId, stems) }
    stems.add(row.stem)
  }
  const parsedEntries = splitEntries.map(row => {
    let candidateBase = row.stem
    let ordinal: string | null = null
    if (row.entry.machineId && row.stem) {
      const ordMatch = KERNEL_ORDINAL_RE.exec(row.stem)
      if (ordMatch && stemsByMachine.get(row.entry.machineId)?.has(ordMatch[1]!)) {
        candidateBase = ordMatch[1]!
        ordinal = ordMatch[2]!
      }
    }
    return { ...row, candidateBase, ordinal }
  })
  const machineIdsByCandidateBase = new Map<string, Set<string>>()
  for (const row of parsedEntries) {
    if (!row.entry.machineId || !row.candidateBase) continue
    let ids = machineIdsByCandidateBase.get(row.candidateBase)
    if (!ids) { ids = new Set(); machineIdsByCandidateBase.set(row.candidateBase, ids) }
    ids.add(row.entry.machineId)
  }

  const byId: Record<string, KernelItem> = {}
  for (const row of parsedEntries) {
    const { entry, label } = row
    const previous = state.byId[entry.kernelId]
    const reported = entry.lastSeenAt ?? null
    const suffixIsDisambiguator = Boolean(
      row.suffix
      && row.entry.machineId
      && (
        (machineIdsByCandidateBase.get(row.candidateBase)?.size ?? 0) > 1
        || (previous?.rawMachineName === row.candidateBase && previous.directorySuffix === row.suffix)
      ),
    )
    const entryRawMachine = label ? (suffixIsDisambiguator || row.ordinal ? row.candidateBase : label) : null
    const entrySuffix = suffixIsDisambiguator ? row.suffix : null
    const entryOrdinal = suffixIsDisambiguator || row.ordinal ? row.ordinal : null
    const entryTracksMachine = entry.machineName != null && entry.displayName === entry.machineName
    // A kernel too old to open supplies no machine list; while no other kernel does either, the directory is the only word on
    // its machine, and its offline ends Update needed: a stopped machine is Offline.
    const outdatedAndGone = previous?.connectivity.state === "needs-update" && previous.machinePresence === "unknown" && entry.presence === "offline"
    const kept = previous !== undefined && !outdatedAndGone && !untriedAndOffline(previous, entry) && !(previous.connectivity.state === "unknown" && entry.presence !== "unknown")
    // Where the directory decides Offline, it is definitive: what earlier connection attempts counted says nothing of a stopped
    // machine, and kept it would turn Offline back into Reconnecting (advanceConnectivity).
    const directoryOffline = !kept && entry.presence === "offline"
    const freshHeartbeat = entry.presence !== "offline" && reported !== null && reported > (previous?.heartbeatAt ?? 0)
    const staleName = Boolean(
      previous?.renamed
      && (previous.renamed.from.includes(entry.displayName) || (entryTracksMachine && entryRawMachine != null && previous.renamed.from.includes(entryRawMachine))),
    )
    const staleMachine = Boolean(
      previous?.renamed
      && entry.machineName != null
      && (
        previous.renamed.fromMachine?.includes(entry.machineName)
        || previous.renamed.from.includes(entry.machineName)
        || (entryRawMachine != null && (previous.renamed.fromMachine?.includes(entryRawMachine) || previous.renamed.from.includes(entryRawMachine)))
      ),
    )
    const keepRename = staleName || staleMachine
    const nextTracksMachine = keepRename ? (previous!.nameTracksMachine ?? entryTracksMachine) : entryTracksMachine
    byId[entry.kernelId] = {
      id: entry.kernelId,
      name: staleName ? previous!.renamed!.to : entry.displayName,
      ...(keepRename ? { renamed: previous!.renamed } : {}),
      ...(entry.shared ? { shared: true } : {}),
      ...(entry.stale ? { stale: true } : {}),
      machineId: entry.machineId ?? null,
      machineName: staleMachine ? (previous!.machineName ?? previous!.renamed!.to) : (entry.machineName ?? null),
      rawMachineName: staleMachine ? (previous!.rawMachineName ?? previous!.machineName ?? previous!.renamed!.to) : entryRawMachine,
      rawDisplayName: nextTracksMachine ? null : (staleName ? (previous!.rawDisplayName ?? previous!.renamed!.to) : entry.displayName),
      directorySuffix: entrySuffix ?? previous?.directorySuffix ?? null,
      kernelOrdinal: staleMachine ? (previous!.kernelOrdinal ?? entryOrdinal) : entryOrdinal,
      nameTracksMachine: nextTracksMachine,
      issuer: entry.issuer,
      heartbeatAt: reported,
      heardAt: freshHeartbeat ? now : previous?.heardAt ?? null,
      presence: entry.presence,
      // A fresh heartbeat for the kernel itself ends a stopped verdict; the machine list then speaks again (applyMachinePresence).
      machinePresence: previous?.machinePresence === "stopped" && freshHeartbeat ? "unknown" : previous?.machinePresence ?? "unknown",
      link: directoryOffline ? null : previous?.link ?? null,
      lastSeenAt: Math.max(previous?.lastSeenAt ?? 0, reported ?? 0) || null,
      connectivity: kept ? previous.connectivity : { state: entry.presence === "offline" ? "offline" : entry.presence === "unknown" ? "unknown" : "connecting" },
      failedSince: directoryOffline ? null : previous?.failedSince ?? null,
      failedAttempts: directoryOffline ? 0 : previous?.failedAttempts ?? 0,
      droppedAt: directoryOffline ? null : previous?.droppedAt ?? null,
      ...(previous?.lastProtocol !== undefined ? { lastProtocol: previous.lastProtocol } : typeof (entry as { readonly lastProtocol?: number }).lastProtocol === "number" ? { lastProtocol: (entry as { readonly lastProtocol?: number }).lastProtocol } : {}),
    }
    // A kernel that came back, or a fresh heartbeat of a dormant one, makes it worth trying again at once.
    if (previous && (kernelCameBack(previous, entry) || ["offline", "unreachable"].includes(previous.connectivity.state) && entry.presence !== "offline" && reported !== null && reported > (previous.heartbeatAt ?? 0))) {
      byId[entry.kernelId] = { ...byId[entry.kernelId]!, link: null, failedSince: null, failedAttempts: 0, connectivity: { state: "connecting" } }
    }
  }
  const retained = state.order.filter(id => byId[id])
  const added = Object.values(byId).filter(kernel => !state.byId[kernel.id]).sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" }) || a.id.localeCompare(b.id)).map(kernel => kernel.id)
  const order = [...retained, ...added]
  return advanceConnectivity(disambiguateMachineNames({ order, byId }), now)
}

export function applyLinkStatus(state: KernelsState, kernelId: KernelId, status: KernelLinkStatus | null, now = Date.now()): KernelsState {
  const item = state.byId[kernelId]
  if (!item) return state
  const ready = status?.state === "ready"
  const next: KernelItem = {
    ...item, link: status,
    lastSeenAt: ready ? now : item.lastSeenAt,
    failedSince: ready ? null : item.failedSince ?? now,
    droppedAt: ready ? null : item.link?.state === "ready" ? now : item.droppedAt,
    failedAttempts: ready ? 0 : item.failedAttempts + Number(status?.state === "unreachable" && item.link?.state !== "unreachable" || status?.state === "reconnecting" && status.attemptFailed === true),
    connectivity: ready ? { state: "connected", protocol: status.protocol } : status?.state === "access-expired" ? { state: "access-expired", issuer: status.issuer } : status?.state === "needs-update" ? { state: "needs-update", protocol: status.protocol } : status !== null && item.connectivity.state === "unknown" ? { state: "connecting" } : item.connectivity,
    ...(ready ? { lastProtocol: status.protocol } : item.lastProtocol !== undefined ? { lastProtocol: item.lastProtocol } : {}),
  }
  let updated: KernelsState = { ...state, byId: { ...state.byId, [kernelId]: next } }
  if (ready && typeof status.machineName === "string" && status.machineName.trim()) {
    updated = applyObservedMachineName(updated, kernelId, status.machineName.trim())
  }
  if (ready) {
    updated = disambiguateMachineNames(updated)
  }
  return advanceConnectivity(updated, now)
}

/** A kernel that was reached a moment ago is a slow one until proven otherwise, so it is not given up yet. */
export const lostRecently = (item: Pick<KernelItem, "droppedAt">, now: number) => item.droppedAt !== null && now - item.droppedAt < lastKnownKernelMs

/** The person's Cloud sign-in has ended: the kernels it reached say so, and none of them is disconnected. */
export function cloudSignedOut(kernels: readonly { readonly connectivity: KernelConnectivity }[]): boolean {
  return kernels.some(kernel => kernel.connectivity.state === "access-expired" && kernel.connectivity.issuer === "cloud")
}

/** This device's own local Chariox session ended because Chariox was restarted. */
export function localSessionRestarted(kernels: readonly { readonly connectivity: KernelConnectivity }[]): boolean {
  return kernels.some(kernel => kernel.connectivity.state === "access-expired" && kernel.connectivity.issuer === "local")
}

/** Called on the central clock, including while the network is completely silent. */
export function advanceConnectivity(state: KernelsState, now: number): KernelsState {
  let next = state
  for (const id of state.order) {
    const item = state.byId[id]!
    if (item.failedSince === null || item.link?.state === "ready" || item.connectivity.state === "access-expired" || item.connectivity.state === "needs-update") continue
    const elapsed = now - item.failedSince
    let connectivity = item.connectivity
    // A kernel already settled offline or unreachable never reverts to reconnecting on a retired/failed attempt or elapsed grace; only a ready link, fresh presence, or an explicit reconnect leaves offline.
    const settled = item.connectivity.state === "offline" || item.connectivity.state === "unreachable"
    // The device's own offline report is certain, so it needs no grace; it says nothing of the kernel, so it never turns red.
    if (!settled && item.link?.state === "reconnecting" && item.link.networkOffline) {
      connectivity = { state: "reconnecting", reason: item.link.reason, since: item.failedSince }
    } else if (elapsed >= connectionOfflineMs && item.failedAttempts >= connectionOfflineAttempts && !lostRecently(item, now)) {
      connectivity = item.presence === "offline" ? { state: "offline" } : { state: "unreachable", reason: "The machine has not answered repeated connection attempts." }
    } else if (!settled && item.link?.state === "reconnecting" && !item.link.transportReady) {
      // Once the link itself is lost (socket closed or target disconnected), show Reconnecting immediately instead of holding a green dot.
      connectivity = { state: "reconnecting", reason: item.link.reason, since: item.failedSince }
    } else if (!settled && (
      // The relay itself reported this kernel disconnected: certain, so leave green at once while still allowing offline settlement.
      (item.link?.state === "reconnecting" && isKernelTargetAwayMessage(item.link.reason))
      || (elapsed >= connectionGraceMs && (item.failedAttempts > 0 || item.link?.state === "reconnecting" || item.connectivity.state === "connected"))
    )) {
      connectivity = { state: "reconnecting", reason: "Reconnecting to the machine…", since: item.failedSince }
    }
    if (JSON.stringify(connectivity) !== JSON.stringify(item.connectivity)) next = { ...next, byId: { ...next.byId, [id]: { ...item, connectivity } } }
  }
  return next
}

/** What the one display derivation reads of a kernel. */
export type DerivableKernel = Pick<KernelItem, "connectivity" | "machinePresence"> & Partial<Pick<KernelItem, "link" | "failedAttempts">>

/**
 * What a row says of the kernel: the one derivation every dot and every agent reads. A kernel its running machine confirms stopped
 * is Offline unless its own link is ready. Otherwise first-hand evidence (this client's own link: a
 * link that was ready and dropped, or attempts that failed) is never softened by second-hand evidence. Only while the client has no
 * verdict of its own does the machine list speak: a dropped machine is reconnecting, and a listed one is never "Offline" (Cloud's
 * heartbeat runs behind the kernel's own list, which decides).
 */
export function kernelConnectivity(kernel: DerivableKernel): KernelConnectivity {
  const { connectivity } = kernel
  // Its running machine's list confirms it stopped: whatever its dropped link still tries, it is Offline. A ready link speaks for itself.
  if (kernel.machinePresence === "stopped" && kernel.link?.state !== "ready") return { state: "offline" }
  // A verdict of its own: the link answered, dropped or failed attempts; a first attempt still under way is none.
  const firstHand = (kernel.link != null && kernel.link.state !== "connecting") || (kernel.failedAttempts ?? 0) > 0
  if (firstHand) return connectivity
  if (kernel.machinePresence === "reconnecting" && ["unknown", "connecting", "offline", "unreachable"].includes(connectivity.state)) return { state: "reconnecting", reason: "The machine dropped and has not come back yet." }
  if (kernel.machinePresence === "online" && connectivity.state === "offline") return { state: "reconnecting", reason: "The directory has not heard from this machine yet; it is still listed." }
  return connectivity
}

/**
 * Whether the kernel's machine is up, so the kernel belongs in a list. The connected kernel's machine list decides once it has
 * answered: a machine it lists (online or reconnecting) is up, any other is offline. Until a kernel has answered, nothing is
 * known to hide it, so only what the control plane already calls offline stays out.
 */
export function kernelMachineIsUp(kernel: KernelStatus): boolean {
  if (kernel.machinePresence === "unlisted") return false
  if (kernel.machinePresence === "unknown") return kernel.connectivity.state !== "offline"
  return true
}

/** Whether a person can choose this kernel: it runs on a machine that is up, and this browser is not known to be unable to reach it. */
export function kernelIsListed(kernel: KernelStatus): boolean {
  return kernelMachineIsUp(kernel) && kernel.machinePresence !== "stopped" && !["unreachable", "access-expired", "needs-update"].includes(kernel.connectivity.state)
}

/**
 * Records on each kernel what the machine list says of it, in one derivation with the kernel's own link. A ready link speaks for its
 * own kernel only. An online machine's list that does not name a kernel, or the directory's offline for a kernel on the answering
 * kernel's own machine (which no list names), says it stopped only once its link has stayed down through the grace a dropped link
 * gets (`lostRecently`): until then it is Reconnecting with its link. No list yet, or a list with no membership for the machine
 * (reconnecting, carried, or the answering kernel's own machine), leaves a stopped kernel stopped; only the list naming it, its ready
 * link or a fresh heartbeat ends that. A heartbeat received after the list outranks the list's silence about the kernel until a newer list.
 * Any other kernel on a machine that is up but unlisted is unknown, so the directory's word stands.
 */
export function applyMachinePresence(state: KernelsState, machines: MachinesState, now = Date.now()): KernelsState {
  let next = state
  const online = onlineMachineIds(state)
  for (const id of state.order) {
    const item = state.byId[id]!
    const listed = machinePresence(machines, item.machineId)
    const machineListed = listed === "online" || listed === "reconnecting"
    const ownMachineUp = listed === "unlisted" && online.has(item.machineId!)
    // What the lists say of this kernel itself: named, absent, or nothing (no membership for its machine).
    const named = machineListed ? machineKernelMembership(machines, item.machineId!, id) : null
    // A heartbeat this page received after the list is newer evidence than the list's silence about the kernel.
    const heardAfterList = machines.phase === "known" && item.heardAt !== null && item.heardAt > machines.at
    const membership = named !== null ? named === "stopped" && heardAfterList ? "unknown" : named : ownMachineUp && item.presence === "offline" ? "stopped" : "unknown"
    // A verdict holds until the list names the kernel, its link is ready, or a fresh heartbeat (`applyDirectory`) ends it.
    const stopped = item.link?.state !== "ready" && (membership === "stopped" && !lostRecently(item, now) || (machineListed || ownMachineUp || listed === "unknown") && membership !== "running" && item.machinePresence === "stopped")
    const machinePresenceNow: KernelMachinePresence = item.link?.state === "ready" ? "online" : stopped ? "stopped" : ownMachineUp ? "unknown" : listed
    if (machinePresenceNow !== item.machinePresence) next = { ...next, byId: { ...next.byId, [id]: { ...item, machinePresence: machinePresenceNow } } }
  }
  return next === state ? state : disambiguateMachineNames(next)
}

/**
 * The kernel's own status, as the store holds it. The availability rules read only this: a row's words come from `kernelConnectivity`,
 * which says "Reconnecting…" for a kernel on a reconnecting machine whatever its own link says, and must never decide a chooser.
 * (`link` is here so that a row, which has no link, cannot be passed by mistake.)
 */
export type KernelStatus = Pick<KernelItem, "connectivity" | "machinePresence" | "link">

/** How every chooser and list treats a kernel, settled once from its own status. */
export interface KernelAvailability {
  /** Its machine is up, so a list of machines shows it. */
  readonly machineUp: boolean
  /** A list shows it: one a person can choose, or one too old to open, whose row says Update needed. */
  readonly shown: boolean
  /** A person can choose it. */
  readonly listed: boolean
}

export const kernelAvailability = (kernel: KernelStatus): KernelAvailability => ({ machineUp: kernelMachineIsUp(kernel), shown: kernelIsShown(kernel), listed: kernelIsListed(kernel) })

/** A kernel as every chooser shows it: the row's words (`kernelConnectivity`) and the availability its own status settles. */
export interface KernelChoice {
  readonly id: KernelId
  readonly name: string
  readonly machineId?: string | null
  readonly machineName: string | null
  readonly lastSeenAt: number | null
  readonly connectivity: KernelConnectivity
  readonly machinePresence: KernelMachinePresence
  readonly availability: KernelAvailability
}

export const kernelChoice = (kernel: KernelItem): KernelChoice => ({
  id: kernel.id, name: kernel.name, ...(kernel.machineId ? { machineId: kernel.machineId } : {}), machineName: kernel.machineName, lastSeenAt: kernel.lastSeenAt,
  connectivity: kernelConnectivity(kernel), machinePresence: kernel.machinePresence, availability: kernelAvailability(kernel),
})

/** Every kernel of the store as a chooser shows it, in the order of the directory. */
export const kernelChoices = (state: KernelsState): readonly KernelChoice[] => state.order.flatMap(id => state.byId[id] ? [kernelChoice(state.byId[id]!)] : [])

/** Whether a list shows this kernel: one a person can choose, or one whose machine is up but too old to open, whose row says Update needed. */
export function kernelIsShown(kernel: KernelStatus): boolean {
  return kernelIsListed(kernel) || kernelMachineIsUp(kernel) && kernel.machinePresence !== "stopped" && kernel.connectivity.state === "needs-update"
}

/**
 * The kernel's own relay registration settles Update needed before any link is tried: a listed kernel below the web's minimum,
 * or one too old to report a protocol, cannot be opened, and one that was marked and now reports the web's protocol is tried again.
 * A kernel whose link is ready speaks for itself; an offline machine, or a kernel its running machine no longer names, is Offline, whatever protocol it last reported.
 */
export function applyRemoteProtocols(state: KernelsState, protocols: ReadonlyMap<KernelId, number | null>): KernelsState {
  let next = state
  for (const id of state.order) {
    const item = state.byId[id]!
    if (item.link?.state === "ready") continue
    const marked = item.connectivity.state === "needs-update"
    // A list that stops naming the kernel says nothing of its protocol; only its machine going away ends the mark.
    const protocol = protocols.has(id) ? protocols.get(id)! : undefined
    const connectivity: KernelConnectivity | null = !kernelMachineIsUp(item) || item.machinePresence === "stopped" ? marked ? { state: "offline" } : null
      : protocol === undefined ? null
      : protocol === null || protocol < webMinimumKernelProtocol ? marked && item.connectivity.protocol === protocol ? null : { state: "needs-update", protocol }
      : marked ? { state: "connecting" } : null
    if (connectivity) next = { ...next, byId: { ...next.byId, [id]: { ...item, connectivity, ...connectivity.state === "needs-update" ? {} : { link: null, failedSince: null, failedAttempts: 0 } } } }
  }
  return next
}

const sameName = (name: string) => name.trim().toLocaleLowerCase()

/**
 * The kernels a chooser offers, in the order given: those that answer or are being reached, except a kernel that is not
 * answering yet and has the name of one that is. That is a stale target of an enrollment that was never finished (or an
 * older enrollment of the same machine); the one that answers is the machine, so the other is never offered or preselected.
 */
export function listedKernels<T extends Pick<KernelChoice, "name" | "connectivity" | "availability">>(kernels: readonly T[]): readonly T[] {
  const answering = new Set(kernels.filter(kernel => kernel.connectivity?.state === "connected").map(kernel => sameName(kernel.name)))
  return kernels.filter(kernel => Boolean(kernel.availability?.shown) && (kernel.connectivity?.state === "connected" || !answering.has(sameName(kernel.name))))
}

/** The ids a chooser shows, in the order of the directory: the ones a person can choose and the ones that need an update (shown, never selectable). */
export function shownKernelIds(state: KernelsState): readonly KernelId[] {
  return listedKernels(kernelChoices(state)).map(kernel => kernel.id)
}

/** The ids a person can choose: `shownKernelIds` without the ones that need an update. */
export function listedKernelIds(state: KernelsState): readonly KernelId[] {
  return shownKernelIds(state).filter(id => kernelIsListed(state.byId[id]!))
}

/** The kernels that answer right now: what a copy to a new machine can start from. */
export function answeringKernelIds(state: KernelsState): ReadonlySet<KernelId> {
  return new Set(state.order.filter(id => state.byId[id]?.connectivity.state === "connected"))
}

/** A fresh chooser starts with a reachable kernel, then one it is still trying; none when nothing is. */
export function defaultKernel(state: KernelsState): KernelId | null {
  const listed = listedKernelIds(state)
  return listed.find(id => state.byId[id]?.connectivity.state === "connected") ?? listed[0] ?? null
}

export function connectivityLabel(connectivity: KernelConnectivity): string {
  switch (connectivity.state) {
    case "offline": return "Offline"
    case "unknown": return "Checking…"
    case "connecting": return "Connecting…"
    case "connected": return "Connected"
    case "reconnecting": return "Reconnecting…"
    case "unreachable": return "Cannot reach the machine"
    case "access-expired": return accessExpiredAdvice[connectivity.issuer]
    case "needs-update": return `Update needed: this machine ${connectivity.protocol === null ? "did not report its protocol" : `runs protocol ${connectivity.protocol}`}, needs ${webMinimumKernelProtocol}`
  }
}

const accessExpiredAdvice: Readonly<Record<RelayTokenIssuer, string>> = {
  cloud: "Signed out",
  kernel: "Access ended. Pair with the machine again.",
  local: "Chariox was restarted. Open it again to go on.",
  pasted: "Connection token expired. Paste a new one.",
}

/** Whether what a row stands for is a kernel whose state is Update needed. */
export const needsUpdate = (source: { readonly connectivity?: KernelConnectivity | null }) => source.connectivity?.state === "needs-update"

/** Human-readable connectivity label for a kernel (keeps view code off `.connectivity`). */
export const kernelConnectivityLabel = (source: { readonly connectivity?: KernelConnectivity | null }): string =>
  source.connectivity ? connectivityLabel(source.connectivity) : ""


/**
 * The seam for a kernel presence event (kernel id, online, offline or degraded, since): it writes what the directory writes, and every
 * dot and agent follows the one derivation. A degraded kernel reads Reconnecting until its link settles it.
 */
export function applyKernelPresence(state: KernelsState, event: { readonly kernelId: KernelId; readonly state: "online" | "offline" | "degraded"; readonly since: number }, now = Date.now()): KernelsState {
  const item = state.byId[event.kernelId]
  if (!item) return state
  if (event.state === "degraded") return item.link?.state === "ready" ? state : { ...state, byId: { ...state.byId, [event.kernelId]: { ...item, connectivity: { state: "reconnecting", reason: "The machine is not answering.", since: event.since } } } }
  const presence = event.state === "offline" ? "offline" as const : "online" as const
  const entries = state.order.map((id): KernelEntry => {
    const kernel = state.byId[id]!
    const displayName = kernel.nameTracksMachine && kernel.machineName
      ? kernel.machineName
      : (kernel.rawDisplayName ?? kernel.name)
    const base = { kernelId: id, displayName, issuer: kernel.issuer, machineId: kernel.machineId ?? null, machineName: kernel.machineName, ...kernel.shared ? { shared: true as const } : {}, ...kernel.stale ? { stale: true as const } : {} }
    return id === event.kernelId ? { ...base, presence, lastSeenAt: event.since } : { ...base, presence: kernel.presence, lastSeenAt: kernel.heartbeatAt }
  })
  return applyDirectory(state, entries, now)
}
