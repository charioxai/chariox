// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useRef, useSyncExternalStore } from "react"
import type { KernelId, Resource, ResourceView } from "@chariox/terminal-domain"

import { useDataStore, useOptionalDataStore } from "./data-context.js"

const neverLoaded: ResourceView<never> = Object.freeze({ state: "never-loaded" })
const noopSubscribe = () => () => {}

/**
 * Like `useResource`, returning `never-loaded` when no `DataProvider` is mounted (such as isolated unit tests).
 */
export function useOptionalResource<T, P>(resource: Resource<T, P>, kernel: KernelId | null, params: P): ResourceView<T> {
  const store = useOptionalDataStore()
  const encoded = resource.params.encode(params)
  const latest = useRef(params)
  latest.current = params
  const snapshot = useCallback(() => store ? store.view(resource, kernel, latest.current) : neverLoaded as ResourceView<T>, [store, resource, kernel, encoded])
  return useSyncExternalStore(store ? store.subscribe : noopSubscribe, snapshot, snapshot)
}

/**
 * What a window shows of one resource: the remembered or fresh data, or `never-loaded` on the very first visit.
 * It reads the layer's memory synchronously, so the first render already has the remembered data; new data merges in place.
 */
export function useResource<T, P>(resource: Resource<T, P>, kernel: KernelId | null, params: P): ResourceView<T> {
  const store = useDataStore()
  // The parameters are read through their encoding, so an equal object made on every render is the same resource.
  const encoded = resource.params.encode(params)
  const latest = useRef(params)
  latest.current = params
  const snapshot = useCallback(() => store.view(resource, kernel, latest.current), [store, resource, kernel, encoded])
  return useSyncExternalStore(store.subscribe, snapshot, snapshot)
}

type Holder<T> = ReturnType<ReturnType<typeof useDataStore>["holders"]>[number] & { readonly data: T }

/** Every record of one resource, on every kernel that holds one, as the layer remembers them; the list keeps its identity until a record's data changes. */
export function useHolders<T, P>(resource: Resource<T, P>, enabled = true): readonly Holder<T>[] {
  const store = useDataStore()
  const last = useRef<readonly Holder<T>[]>(emptyHolders)
  const snapshot = useCallback(() => {
    if (!enabled) return emptyHolders
    const next = store.holders(resource) as readonly Holder<T>[]
    const same = next.length === last.current.length && next.every((holder, index) => holder.kernel === last.current[index]!.kernel && holder.params === last.current[index]!.params && holder.data === last.current[index]!.data)
    if (!same) last.current = next
    return last.current
  }, [store, resource, enabled])
  return useSyncExternalStore(enabled ? store.subscribe : noopSubscribe, snapshot, snapshot)
}

const emptyHolders: readonly never[] = Object.freeze([])

/** Like `useHolders`, returning an empty list when no `DataProvider` is mounted (such as isolated unit tests). */
export function useOptionalHolders<T, P>(resource: Resource<T, P>): readonly Holder<T>[] {
  const store = useOptionalDataStore()
  const last = useRef<readonly Holder<T>[]>(emptyHolders)
  const snapshot = useCallback(() => {
    if (!store) return emptyHolders
    const next = store.holders(resource) as readonly Holder<T>[]
    const same = next.length === last.current.length && next.every((holder, index) => holder.kernel === last.current[index]!.kernel && holder.params === last.current[index]!.params && holder.data === last.current[index]!.data)
    if (!same) last.current = next
    return last.current
  }, [store, resource])
  return useSyncExternalStore(store ? store.subscribe : noopSubscribe, snapshot, snapshot)
}
