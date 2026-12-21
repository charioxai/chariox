// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// This client's copy of the person document: every entry it holds, numbered by its own local sequence in the
// order they changed the copy, the hybrid logical clock its writes are stamped with, one sync cursor per kernel, and the "this device only"
// layer: layout choices kept on this client alone, never sent, painted over their section. The functions here are pure: the person-doc
// client runs them inside the persistence's one transaction.
import {
  mergePersonDocEntries,
  nextPersonDocStamp,
  observePersonDocStamp,
  resolvePersonDoc,
  validatePersonDocEntry,
  type PersonDocEntry,
  type PersonDocJson,
  type PersonDocStamp,
  type PersonDocSynced,
  type ResolvedPersonDoc,
} from "@chariox/kernel-client/person-doc"

/** One entry and where this copy learned it: `from` is the kernel it came from, null for this client's own write. */
export interface PersonDocHeld {
  readonly entry: PersonDocEntry
  readonly seq: number
  readonly from: string | null
}

/** `after`: the kernel's newest sequence this copy has seen; `sent`: the local sequence up to which that kernel has every entry. */
export interface PersonDocCursor {
  readonly after: number
  readonly sent: number
}

export interface PersonDocCopy {
  readonly principal: string
  /** Made once for this copy; it only breaks stamp ties and names nothing. */
  readonly replica: string
  readonly clock: PersonDocStamp
  /** Counts every change of what this copy shows: each entry it took in, and each change of its device-only layer. */
  readonly sequence: number
  readonly entries: readonly PersonDocHeld[]
  readonly cursors: Readonly<Record<string, PersonDocCursor>>
  /** The device-only layer: a layout field's path (`layout.desktop.panelWidth`) and its value on this client; null is the default. */
  readonly deviceOnly: Readonly<Record<string, PersonDocJson>>
}

/** A newest-wins write this client makes, by "you" unless an agent made it. */
export interface PersonDocValue {
  readonly path: string
  readonly value: PersonDocJson
}

/** A value, or an add or a remove of an add-wins set element (a theme, a dock app). */
export type PersonDocWrite = PersonDocValue | { readonly op: "add" | "remove"; readonly path: string }

/** History-aware helpers passed to `PersonDocClient.write` callbacks so theme creates/imports never inherit tombstoned fields. */
export interface PersonDocWriteContext {
  /** Paths under `prefix` whose newest stored `set` value is non-null (including under tombstoned elements). */
  storedPaths(prefix: string): readonly string[]
  /** Theme ids present anywhere in this copy's history (live or tombstoned), so new slugs never collide with deleted themes. */
  readonly storedThemeIds: readonly string[]
}

/** Every path under `prefix` whose newest stored `op: "set"` value is non-null (in HLC stamp order). */
export function storedPersonDocPaths(copy: PersonDocCopy, prefix: string): readonly string[] {
  const newest = new Map<string, PersonDocJson>()
  for (const entry of mergePersonDocEntries(copy.entries.map(item => item.entry), [])) {
    if (entry.op === "set" && entry.path.startsWith(prefix)) newest.set(entry.path, entry.value)
  }
  return [...newest.entries()].filter(([, value]) => value !== null).map(([path]) => path).sort()
}

/** Every own-theme id referenced anywhere in `copy.entries` (live or tombstoned). */
export function storedPersonDocThemeIds(copy: PersonDocCopy): readonly string[] {
  const ids = new Set<string>()
  for (const { entry } of copy.entries) {
    if (!entry.path.startsWith("themes.")) continue
    const dot = entry.path.indexOf(".", 7)
    const id = dot < 0 ? entry.path.slice(7) : entry.path.slice(7, dot)
    if (id) ids.add(id)
  }
  return [...ids].sort()
}

/** What goes to one kernel: the entries it has not had from this copy, and the local sequence they reach. */
export interface PersonDocOutgoing {
  readonly after: number
  readonly entries: readonly PersonDocEntry[]
  readonly upTo: number
}

const replicaPattern = /^[0-9a-f]{16}$/

export function newPersonDocCopy(principal: string, replica: string): PersonDocCopy {
  if (!replicaPattern.test(replica)) throw new Error(`A person document replica is 16 lowercase hex digits, not "${replica}"`)
  return { principal, replica, clock: { ms: 0, n: 0, r: replica }, sequence: 0, entries: [], cursors: {}, deviceOnly: {} }
}

/**
 * Writes each change with the next stamp of this copy's clock. A value whose path is in the device-only layer changes that layer instead:
 * it stays on this client. A remove carries every add stamp this copy holds of the element (its tombstone). A path the engine refuses is a
 * bug in the caller, so it throws.
 */
export function writePersonDoc(copy: PersonDocCopy, writes: readonly PersonDocWrite[], nowMs: number, by = "you"): PersonDocCopy {
  let { clock, sequence } = copy
  let deviceOnly = copy.deviceOnly
  const added: PersonDocHeld[] = []
  for (const write of writes) {
    if (!("op" in write) && Object.hasOwn(deviceOnly, write.path)) {
      deviceOnly = { ...deviceOnly, [write.path]: write.value }
      sequence += 1
      continue
    }
    const dockMatch = /^layout\.(desktop|phone)\.dock\.apps\.([A-Za-z0-9_-]+)(?:\.(position))?$/.exec(write.path)
    if (dockMatch) {
      const dockKey = `layout.${dockMatch[1]}.dock`
      if (Object.hasOwn(deviceOnly, dockKey)) {
        const apps = cloneDockApps(deviceOnly[dockKey])
        const app = dockMatch[2]!
        if ("op" in write) {
          if (write.op === "add") apps[app] = apps[app] ?? {}
          else delete apps[app]
        } else if (dockMatch[3] === "position") {
          apps[app] = typeof write.value === "string" ? { position: write.value } : {}
        }
        deviceOnly = { ...deviceOnly, [dockKey]: apps }
        sequence += 1
        continue
      }
    }
    clock = nextPersonDocStamp(clock, nowMs)
    const entry = "op" in write
      ? write.op === "add" ? { path: write.path, op: "add", stamp: clock, by } : { path: write.path, op: "remove", seen: addStampsFromHeld(copy.entries, added, write.path), stamp: clock, by }
      : { path: write.path, op: "set", value: write.value, stamp: clock, by }
    const checked = validatePersonDocEntry(entry)
    if (!checked.ok) throw new Error(`The person document refuses ${write.path} (${checked.refusal}): ${checked.reason}`)
    added.push({ entry: checked.entry, seq: ++sequence, from: null })
  }
  return { ...copy, clock, sequence, entries: [...copy.entries, ...added], deviceOnly }
}

/** The stamps that add `element`: its adds and every value written under it (an edit counts as an add). */
function addStampsFromHeld(existing: readonly PersonDocHeld[], added: readonly PersonDocHeld[], element: string): PersonDocStamp[] {
  const prefix = `${element}.`
  const stamps: PersonDocStamp[] = []
  for (let i = 0; i < existing.length; i += 1) {
    const entry = existing[i]!.entry
    if (entry.op !== "remove" && (entry.path === element || entry.path.startsWith(prefix))) stamps.push(entry.stamp)
  }
  for (let i = 0; i < added.length; i += 1) {
    const entry = added[i]!.entry
    if (entry.op !== "remove" && (entry.path === element || entry.path.startsWith(prefix))) stamps.push(entry.stamp)
  }
  return stamps
}

const deviceOnlyPath = /^layout\.(?:desktop|phone)\.[A-Za-z0-9_-]+$/

function cloneDockApps(value: unknown): Record<string, { position?: string }> {
  const out: Record<string, { position?: string }> = {}
  if (typeof value !== "object" || value === null || Array.isArray(value)) return out
  for (const [app, item] of Object.entries(value as Record<string, unknown>)) {
    if (typeof item === "object" && item !== null && !Array.isArray(item) && typeof (item as { position?: unknown }).position === "string") {
      out[app] = { position: (item as { position: string }).position }
    } else {
      out[app] = {}
    }
  }
  return out
}

function validDeviceOnlyDock(value: unknown): boolean {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false
  for (const [app, item] of Object.entries(value as Record<string, unknown>)) {
    if (!/^[A-Za-z0-9_-]+$/.test(app) || typeof item !== "object" || item === null || Array.isArray(item)) return false
    const keys = Object.keys(item as Record<string, unknown>)
    if (keys.some(key => key !== "position")) return false
    const position = (item as { position?: unknown }).position
    if (position !== undefined && typeof position !== "string") return false
  }
  return true
}

/**
 * Marks a layout field or dock "this device only" (`on`): it keeps the value it shows now on this client, and later changes of it stay
 * here; or unmarks it, and the field shows the document's value again.
 */
export function markPersonDocDeviceOnly(copy: PersonDocCopy, path: string, on: boolean): PersonDocCopy {
  if (!deviceOnlyPath.test(path)) throw new Error(`Only a layout field can be kept on this device, not "${path}"`)
  if (Object.hasOwn(copy.deviceOnly, path) === on) return copy
  const [, kind, field] = path.split(".") as [string, "desktop" | "phone", string]
  const { [path]: _unmarked, ...rest } = copy.deviceOnly
  const current = resolvedPersonDoc(copy).layout[kind]
  const snapshot: PersonDocJson = field === "dock" ? cloneDockApps(current.dock.apps) : (current[field] as PersonDocJson ?? null)
  const deviceOnly = on ? { ...copy.deviceOnly, [path]: snapshot } : rest
  return { ...copy, sequence: copy.sequence + 1, deviceOnly }
}

/** Reset look clears the device-only layer: every field shows the document's value again. */
export function clearPersonDocDeviceOnly(copy: PersonDocCopy): PersonDocCopy {
  return Object.keys(copy.deviceOnly).length === 0 ? copy : { ...copy, sequence: copy.sequence + 1, deviceOnly: {} }
}

/**
 * Takes in what a kernel sent: an entry this copy has not held changes it and gets the next local sequence; the clock observes every
 * stamp, so a later write here wins over it. An entry held already changes nothing (the engine's merge is idempotent).
 */
export function receivePersonDocEntries(copy: PersonDocCopy, kernel: string, entries: readonly PersonDocEntry[], nowMs: number): PersonDocCopy {
  if (entries.length === 0) return copy
  const held = new Map<string, PersonDocHeld>()
  for (let i = 0; i < copy.entries.length; i += 1) {
    const item = copy.entries[i]!
    held.set(stampKey(item.entry.stamp), item)
  }
  let { clock, sequence } = copy
  let changed = false
  for (const entry of entries) {
    clock = observePersonDocStamp(clock, entry.stamp, nowMs)
    const key = stampKey(entry.stamp)
    const current = held.get(key)
    // Two different entries under one stamp come only from a broken copy: every copy keeps the one the engine's merge keeps.
    if (current && mergePersonDocEntries([current.entry], [entry])[0] === current.entry) continue
    held.set(key, { entry, seq: ++sequence, from: kernel })
    changed = true
  }
  if (!changed) return clock === copy.clock ? copy : { ...copy, clock }
  return { ...copy, clock, sequence, entries: [...held.values()].sort((a, b) => a.seq - b.seq) }
}

/** The entries `kernel` has not had from this copy; entries learned from that same kernel are not sent back to it. */
export function personDocOutgoing(copy: PersonDocCopy, kernel: string): PersonDocOutgoing {
  const cursor = copy.cursors[kernel] ?? { after: 0, sent: 0 }
  if (copy.sequence <= cursor.sent) {
    return { after: cursor.after, entries: [], upTo: copy.sequence }
  }
  const entries: PersonDocEntry[] = []
  for (let i = 0; i < copy.entries.length; i += 1) {
    const item = copy.entries[i]!
    if (item.seq > cursor.sent && item.from !== kernel) entries.push(item.entry)
  }
  return {
    after: cursor.after,
    entries,
    upTo: copy.sequence,
  }
}

/**
 * Applies a kernel's answer to a sync that sent the entries up to `upTo`. A kernel whose sequence went back has lost its copy (it was
 * reset): its cursor starts over, so the next sync sends this copy's entries again and reads all of the kernel's.
 */
export function personDocSynced(copy: PersonDocCopy, kernel: string, upTo: number, synced: PersonDocSynced, nowMs: number): { readonly copy: PersonDocCopy; readonly kernelReset: boolean } {
  const cursor = copy.cursors[kernel] ?? { after: 0, sent: 0 }
  if (synced.sequence < cursor.after) return { copy: { ...copy, cursors: { ...copy.cursors, [kernel]: { after: 0, sent: 0 } } }, kernelReset: true }
  const received = receivePersonDocEntries(copy, kernel, synced.entries, nowMs)
  return { copy: { ...received, cursors: { ...received.cursors, [kernel]: { after: synced.sequence, sent: Math.max(cursor.sent, upTo) } } }, kernelReset: false }
}

/** The document as this client shows it: the merged entries, with the device-only layer painted over its sections (null is the default). */
export function resolvedPersonDoc(copy: PersonDocCopy): ResolvedPersonDoc {
  const document = resolvePersonDoc(copy.entries.map(item => item.entry))
  const marked = Object.entries(copy.deviceOnly)
  if (marked.length === 0) return document
  const layout = { desktop: { ...document.layout.desktop }, phone: { ...document.layout.phone } }
  for (const [path, value] of marked) {
    const [, kind, field] = path.split(".") as [string, "desktop" | "phone", string]
    if (field === "dock") layout[kind] = { ...layout[kind], dock: { apps: cloneDockApps(value) } }
    else if (value === null) delete layout[kind][field]
    else layout[kind][field] = value
  }
  return { ...document, layout }
}

/** A stored copy, checked where it enters: anything that is not one (another version, a damaged record) reads as absent. */
export function readPersonDocCopy(value: unknown): PersonDocCopy | undefined {
  if (typeof value !== "object" || value === null) return undefined
  const stored = value as Partial<Record<keyof PersonDocCopy, unknown>>
  if (typeof stored.principal !== "string" || typeof stored.replica !== "string" || !replicaPattern.test(stored.replica)) return undefined
  if (!Number.isSafeInteger(stored.sequence) || !Array.isArray(stored.entries) || typeof stored.cursors !== "object" || stored.cursors === null) return undefined
  const clock = stored.clock as PersonDocStamp | undefined
  if (!clock || !Number.isSafeInteger(clock.ms) || !Number.isSafeInteger(clock.n) || clock.r !== stored.replica) return undefined
  const entries: PersonDocHeld[] = []
  for (const item of stored.entries as readonly Partial<PersonDocHeld>[]) {
    const checked = validatePersonDocEntry(item?.entry)
    if (!checked.ok || !Number.isSafeInteger(item.seq) || !(item.from === null || typeof item.from === "string")) return undefined
    entries.push({ entry: checked.entry, seq: item.seq as number, from: item.from })
  }
  const cursors: Record<string, PersonDocCursor> = {}
  for (const [kernel, cursor] of Object.entries(stored.cursors as Record<string, Partial<PersonDocCursor>>)) {
    if (!Number.isSafeInteger(cursor?.after) || !Number.isSafeInteger(cursor?.sent)) return undefined
    cursors[kernel] = { after: cursor.after as number, sent: cursor.sent as number }
  }
  if (typeof stored.deviceOnly !== "object" || stored.deviceOnly === null) return undefined
  const deviceOnly: Record<string, PersonDocJson> = {}
  for (const [path, value] of Object.entries(stored.deviceOnly)) {
    if (!deviceOnlyPath.test(path)) return undefined
    if (path.endsWith(".dock")) {
      if (!validDeviceOnlyDock(value)) return undefined
      deviceOnly[path] = cloneDockApps(value)
      continue
    }
    if (!validatePersonDocEntry({ path, op: "set", value, stamp: clock, by: "you" }).ok) return undefined
    deviceOnly[path] = value as PersonDocJson
  }
  return { principal: stored.principal, replica: stored.replica, clock: { ms: clock.ms, n: clock.n, r: clock.r }, sequence: stored.sequence as number, entries, cursors, deviceOnly }
}

const stampKey = (stamp: PersonDocStamp) => `${stamp.ms}.${stamp.n}.${stamp.r}`
