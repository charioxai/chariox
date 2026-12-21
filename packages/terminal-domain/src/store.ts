// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The smallest store the domain needs: one value, replaced whole, with
// subscribers. A presentation layer reads it through its own binding
// (React's useSyncExternalStore, a desktop view) without the domain naming it.

export interface Store<T> {
  get(): T
  update(change: (state: T) => T): void
  subscribe(listener: () => void): () => void
}

export function createStore<T>(initial: T): Store<T> {
  let state = initial
  const listeners = new Set<() => void>()
  return {
    get: () => state,
    update(change) {
      const next = change(state)
      if (Object.is(next, state)) return
      state = next
      if (listeners.size === 0) return
      if (listeners.size === 1) {
        for (const listener of listeners) { listener(); break }
        return
      }
      for (const listener of [...listeners]) listener()
    },
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
  }
}
