// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The one last change of Settings > Appearance and Customize: the last reset with what
// it changed and when, and its Undo. One per page, kept with the page's look host, so it stays while Settings is closed and opened again.
// No React here: the resets (their own chunk) write it without reaching the shell's React modules.
import type { LookHost } from "@chariox/ui-web-platform/look-host"

export interface LastChange {
  /** "Reset Accent", "Reset Panes", "Reset everything", "Reset look". */
  readonly title: string
  /** The changed rows' labels, three at most and the number of the rest. */
  readonly what: string
  /** hh:mm, when it happened. */
  readonly at: string
  /** Writes back exactly the values from before the change. */
  readonly undo: () => Promise<void>
}

interface LastStore {
  last: LastChange | null
  readonly listeners: Set<() => void>
  readonly subscribe: (listener: () => void) => () => void
  readonly current: () => LastChange | null
}

const stores = new WeakMap<LookHost, LastStore>()

const storeOf = (look: LookHost): LastStore => {
  let store = stores.get(look)
  if (!store) {
    const made: LastStore = { last: null, listeners: new Set(), subscribe: listener => { made.listeners.add(listener); return () => { made.listeners.delete(listener) } }, current: () => made.last }
    store = made
    stores.set(look, store)
  }
  return store
}

export function setLastChange(look: LookHost, last: LastChange | null): void {
  const store = storeOf(look)
  store.last = last
  for (const listener of [...store.listeners]) {
    try { listener() } catch { /* isolate one subscriber so remaining listeners run */ }
  }
}

/** The last change now, and a subscription to its changes (for `useSyncExternalStore`). */
export function lastChangeOf(look: LookHost): Pick<LastStore, "subscribe" | "current"> {
  return storeOf(look)
}
