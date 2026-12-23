// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useRef, useSyncExternalStore } from "react"

import type { Store } from "@chariox/terminal-domain"

const emptyFiltered: readonly never[] = []

/** Reads a domain store; the component renders again when the store changes. */
export function useStore<T>(store: Pick<Store<T>, "get" | "subscribe">): T {
  return useSyncExternalStore(store.subscribe, store.get)
}

/** Reads a filtered slice of an array store, returning a referentially stable array whenever matching items are unchanged. */
export function useFilteredStore<T>(
  store: Pick<Store<readonly T[]>, "get" | "subscribe">,
  scopeKey: string,
  predicate: (item: T) => boolean,
): readonly T[] {
  const predicateRef = useRef(predicate)
  predicateRef.current = predicate
  const cache = useRef<{ source: readonly T[] | null; scopeKey: string; result: readonly T[] }>({
    source: null,
    scopeKey,
    result: emptyFiltered,
  })
  return useSyncExternalStore(store.subscribe, () => {
    const source = store.get()
    if (source === cache.current.source && scopeKey === cache.current.scopeKey) return cache.current.result
    let next: T[] | null = null
    for (let i = 0; i < source.length; i++) {
      const item = source[i]!
      if (predicateRef.current(item)) {
        if (!next) next = []
        next.push(item)
      }
    }
    const prev = cache.current.result
    const result = !next
      ? emptyFiltered
      : next.length === prev.length && next.every((item, index) => item === prev[index])
        ? prev
        : next
    cache.current = { source, scopeKey, result }
    return result
  })
}
