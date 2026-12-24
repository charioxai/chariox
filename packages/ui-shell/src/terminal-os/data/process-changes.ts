// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createStore, type Navigator, type Store } from "@chariox/terminal-domain"
import type { RoomExecs, RoomSamples } from "../machines/process-tree.js"

/** What the person just did to a command, shown before the machine reports it. `room` is the Room's key in the process lists. */
export type ProcessChange =
  | { readonly room: string; readonly kind: "stopped"; readonly processId: string }
  | { readonly room: string; readonly kind: "stopped-all"; /** What the list showed at the press; a command started later is not hidden. */ readonly processIds: ReadonlySet<string> }
  | { readonly room: string; readonly kind: "started"; readonly processId: string }
  | { readonly room: string; readonly kind: "cancelled"; readonly execId: string }

/** A machine that still lists a command this long after it said yes is believed: the row shows what it reports. */
export const processChangeMs = 10_000

const stores = new WeakMap<Navigator, Store<readonly ProcessChange[]>>()
export function processChanges(navigator: Navigator): Store<readonly ProcessChange[]> {
  let store = stores.get(navigator)
  if (!store) stores.set(navigator, store = createStore<readonly ProcessChange[]>([]))
  return store
}

/** The process lists as they are once the changes took effect. Lists no change touches keep their identity. */
export function samplesAfter(samples: RoomSamples, changes: readonly ProcessChange[]): RoomSamples {
  if (changes.length === 0) return samples
  const next: Record<string, RoomSamples[string]> = { ...samples }
  for (const change of changes) {
    const rows = next[change.room]
    if (!rows || change.kind === "cancelled") continue
    next[change.room] = change.kind === "started" ? rows.map(row => row.process_id === change.processId ? { ...row, state: { kind: "running" as const } } : row)
      : rows.filter(row => change.kind === "stopped" ? row.process_id !== change.processId : !change.processIds.has(row.process_id))
  }
  return next
}

export function execsAfter(execs: RoomExecs, changes: readonly ProcessChange[]): RoomExecs {
  const cancelled = changes.filter(change => change.kind === "cancelled")
  if (cancelled.length === 0) return execs
  const next: Record<string, RoomExecs[string]> = { ...execs }
  for (const change of cancelled) if (next[change.room]) next[change.room] = next[change.room]!.filter(row => row.exec_id !== change.execId)
  return next
}
