// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId } from "../platform/kernel-link.js"
import type { Resource } from "./resource.js"
import type { DataStore } from "./store.js"

export interface OptimisticResourceActionOptions<T, P, A extends readonly unknown[]> {
  readonly store: DataStore
  readonly resource: Resource<T, P>
  readonly kernel: KernelId | null
  readonly params: P
  /**
   * Optional logical item key within a collection resource (e.g. one card, subscription, or source id).
   * Mutations with the same key supersede one another; mutations with distinct keys compose independently
   * over confirmed data so one row settling or failing never clobbers another pending row's prediction.
   */
  readonly itemKey?: string
  readonly predict: (previous: T | undefined, ...args: A) => T | undefined
  /** Return the authoritative value to store immediately, or `undefined` when the kernel's resource feed delivers it. */
  readonly send: (...args: A) => Promise<T | void>
  /**
   * Whether a record carries the change; absent, any record that arrives after the click counts as carrying it. One that does not may
   * have been read before the change, also when it arrives after the machine's answer: the prediction then stays until a record that
   * carries it, but at most `READ_BEFORE_MS` after that answer.
   */
  readonly reflected?: (confirmed: T | undefined, ...args: A) => boolean
}

/** How long after the machine's answer a record may still arrive that was read before the change. */
const READ_BEFORE_MS = 1000

/**
 * Shared client optimistic action controller (Row 670 / UI-OPTIMISTIC-01).
 *
 * Keeps pending mutations per item key, composes all still-pending predictions over the store's last confirmed record
 * (`DataStore.predict`: memory only, never stored or confirmed), stores each authoritative answer, and recomposes
 * remaining pending mutations whenever any mutation confirms, fails, or receives a feed update.
 */
export interface OptimisticResourceController {
  /**
   * Taken when a background read starts; at its answer, true only if no write started meanwhile and none was waiting for the
   * kernel when it started (that read may have been answered before the write was applied, so it is older than the write).
   */
  readonly fence: () => () => boolean
  readonly run: <T, P, A extends readonly unknown[]>(options: OptimisticResourceActionOptions<T, P, A>, ...args: A) => Promise<T | void>
}

interface PendingMutation {
  readonly token: number
  readonly itemKey: string
  readonly apply: (base: unknown) => unknown
  settled: boolean
  /** Whether a record carries the change; dropped `READ_BEFORE_MS` after the answer, when every record counts. */
  reflected: ((confirmed: unknown) => boolean) | null
  /** A record without the change arrived after the answer. */
  overdue: boolean
  beforeRevision: string | null
  beforeConfirmed: number | null
  readonly startPutCount: number
}

export function createOptimisticResourceController(): OptimisticResourceController {
  let revision = 0
  let waiting = 0
  let answered = 0
  let putCount = 0
  const latestTokenByItem = new Map<string, number>()
  const pending: PendingMutation[] = []
  let activeTarget: {
    readonly store: DataStore
    readonly resource: Resource<unknown, unknown>
    readonly kernel: KernelId | null
    readonly params: unknown
  } | null = null
  let unsubscribeStore: (() => void) | null = null
  let recomposing = false

  const clearSubscription = () => {
    unsubscribeStore?.()
    unsubscribeStore = null
  }

  const removeToken = (token: number): boolean => {
    const index = pending.findIndex(entry => entry.token === token)
    if (index === -1) return false
    pending.splice(index, 1)
    return true
  }

  const recompose = () => {
    if (!activeTarget || recomposing) return
    const { store, resource, kernel, params } = activeTarget
    recomposing = true
    try {
      if (pending.length === 0) {
        clearSubscription()
        store.predict(resource, kernel, params, undefined)
        return
      }
      let value: unknown = store.confirmed(resource, kernel, params)
      let hasPrediction = false
      for (const entry of pending) {
        const next = entry.apply(value)
        if (next !== undefined) {
          value = next
          hasPrediction = true
        }
      }
      store.predict(resource, kernel, params, hasPrediction ? value : undefined)
    } finally {
      recomposing = false
    }
  }

  const ensureStoreSubscription = () => {
    if (unsubscribeStore || !activeTarget) return
    const { store, resource, kernel, params } = activeTarget
    unsubscribeStore = store.subscribe(() => {
      if (recomposing || !activeTarget) return
      const curRev = store.revision(resource, kernel, params)
      const curConfirmed = store.confirmedAt(resource, kernel, params)
      for (let i = pending.length - 1; i >= 0; i--) {
        const entry = pending[i]!
        if (entry.settled && (curRev !== entry.beforeRevision || curConfirmed !== entry.beforeConfirmed)) {
          if (entry.reflected && !entry.reflected(store.confirmed(resource, kernel, params))) entry.overdue = true
          else pending.splice(i, 1)
        }
      }
      recompose()
    })
  }

  return {
    fence: () => {
      const at = revision, quiet = waiting === 0
      return () => quiet && revision === at
    },
    run: async (options, ...args) => {
      const { store, resource, kernel, params, predict, send } = options
      const itemKey = options.itemKey ?? ""
      activeTarget = {
        store,
        resource: resource as Resource<unknown, unknown>,
        kernel,
        params,
      }
      const beforeRevision = store.revision(resource, kernel, params)
      const beforeConfirmed = store.confirmedAt(resource, kernel, params)
      const startPutCount = putCount
      const token = ++revision
      latestTokenByItem.set(itemKey, token)
      waiting++
      // A newer mutation on the same item supersedes any earlier pending mutation on that item;
      // mutations on other items stay queued and compose independently over the confirmed baseline.
      for (let i = pending.length - 1; i >= 0; i--) {
        if (pending[i]!.itemKey === itemKey) pending.splice(i, 1)
      }
      const entry: PendingMutation = {
        token,
        itemKey,
        apply: base => predict(base as Parameters<typeof predict>[0], ...args),
        settled: false,
        reflected: options.reflected ? confirmed => options.reflected!(confirmed as Parameters<typeof predict>[0], ...args) : null,
        overdue: false,
        beforeRevision,
        beforeConfirmed,
        startPutCount,
      }
      pending.push(entry)
      ensureStoreSubscription()
      recompose()
      try {
        const confirmed = await send(...args)
        const isCurrentForItem = latestTokenByItem.get(itemKey) === token
        if (confirmed !== undefined) {
          if (isCurrentForItem) removeToken(token)
          // Keep every accepted whole-record answer newer than the last stored answer as the
          // confirmed baseline (even beneath a newer same-item overlay so a later refusal rolls
          // back to the accepted state). When an older-token independent row confirms after a
          // newer-token row already updated the confirmed baseline, merge this row's accepted
          // transition onto the newer baseline instead of overwriting it with a stale snapshot.
          let nextConfirmed: typeof confirmed | undefined
          if (token > answered) {
            answered = token
            nextConfirmed = confirmed
          } else if (isCurrentForItem) {
            const merged = entry.apply(store.confirmed(resource, kernel, params))
            if (merged !== undefined) nextConfirmed = merged as typeof confirmed
          }
          if (nextConfirmed !== undefined) {
            putCount++
            recomposing = true
            try {
              store.put(resource, kernel, params, nextConfirmed)
            } finally {
              recomposing = false
            }
          }
          recompose()
        } else if (isCurrentForItem) {
          const curRev = store.revision(resource, kernel, params)
          const curConfirmed = store.confirmedAt(resource, kernel, params)
          const feedArrived = curRev !== beforeRevision || (curConfirmed !== beforeConfirmed && putCount === startPutCount)
          if (feedArrived && (entry.reflected?.(store.confirmed(resource, kernel, params)) ?? true)) {
            removeToken(token)
            recompose()
          } else {
            entry.settled = true
            entry.beforeRevision = curRev
            entry.beforeConfirmed = curConfirmed
            ensureStoreSubscription()
            if (entry.reflected) setTimeout(() => {
              entry.reflected = null
              if (entry.overdue && removeToken(token)) recompose()
            }, READ_BEFORE_MS)
          }
        }
        return confirmed
      } catch (error) {
        if (latestTokenByItem.get(itemKey) === token) {
          removeToken(token)
          recompose()
        }
        throw error
      } finally {
        waiting--
      }
    },
  }
}
