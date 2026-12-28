// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useRef, useState } from "react"
import { createOptimisticResourceController, isKernelAwayMessage, plainFailureText, type DataStore, type KernelId, type OptimisticResourceController, type Resource } from "@chariox/terminal-domain"
import { reportUiError } from "../ui-error.js"
import { useActionFailureNotice, useDataStore, type ActionFailureNotifier } from "./data-context.js"

const recordKey = <T, P>(kernel: KernelId | null, resource: Resource<T, P>, params: P) =>
  JSON.stringify([kernel, resource.name, resource.params.encode(params)])

const internalIdentifier = /`[^`]*[0-9a-f]{8,}[^`]*`|\b[0-9a-f]{12,}\b/i
const browserFetchError = /^(?:typeerror:\s*)?(?:failed to fetch|load failed|networkerror(?:\s+when\s+attempting\s+to\s+fetch\s+resource)?|the network connection was lost|network request failed)\.?$/i

export interface RollbackNoticeDetails {
  readonly machineName?: string | null | undefined
  readonly revertedTo?: string | null | undefined
  /** The reason in plain words for an answer only this action knows; null leaves it to the general wording. */
  readonly reason?: ((raw: string, machineName?: string | null) => string | null) | undefined
}

/** Something the machine's own system misses (a file, a program, a container) says nothing about the thing the person acted on. */
const systemMisses = /\bos error \d+|\bno such (?:file|container|image|network|volume|process|device|host)\b|\bcommand not found\b|\bnot found at \//i

function machineReason(error: unknown, machineName?: string | null, reason?: RollbackNoticeDetails["reason"]): string {
  const raw = error instanceof Error ? error.message : typeof error === "string" ? error : ""
  const machine = machineName?.trim() || "the machine"
  if (isKernelAwayMessage(raw) || /\b(?:not connected|disconnected|offline|client closed|websocket)\b/i.test(raw)) {
    return `${machine} is offline.`
  }
  const known = reason?.(raw, machineName)
  if (known) return known
  if (/\b(?:timed out|timeout)\b/i.test(raw)) {
    return `${machine} didn’t answer in time.`
  }
  if (!systemMisses.test(raw) && /\b(?:was not found|not found|does not exist|no such|unknown (?:subscription|trigger|workflow|agent|slice))\b/i.test(raw)) {
    return "it no longer exists."
  }
  const plain = plainFailureText(error, "").replace(/\bkernel\b/gi, match => match[0] === "K" ? "Machine" : "machine").trim()
  if (plain && !internalIdentifier.test(plain)) {
    return /[.!?]$/.test(plain) ? plain : `${plain}.`
  }
  return `${machine} refused the change.`
}

/**
 * Plain-language rollback notice for a failed person action (UI Rule 1 / Row 670):
 * explains WHY from the machine's answer, replaces raw browser fetch errors with
 * clear next-step guidance, never leaks internal IDs or "kernel", and names what
 * the visible value reverted to when given.
 */
export function formatRollbackReason(fallback: string, error: unknown, details?: RollbackNoticeDetails): string {
  const summary = fallback.replace(/[.:\s]+$/, "")
  const raw = (error instanceof Error ? error.message : typeof error === "string" ? error : "").trim()
  const back = details?.revertedTo?.trim()
  if (browserFetchError.test(raw)) {
    const base = `${summary}. Try again.`
    return back ? `${base} It’s back to ${back}.` : base
  }
  const why = machineReason(error, details?.machineName, details?.reason)
  const base = why.toLowerCase() === `${summary.toLowerCase()}.` ? `${summary}.` : `${summary}: ${why}`
  return back ? `${base} It’s back to ${back}.` : base
}

/** A view changes authority through an action; repeated clicks share the pending operation. */
export function useAction<A extends readonly unknown[]>(
  name: string,
  action: (...args: A) => Promise<void>,
  options?: {
    readonly failureMessage?: string | ((...args: A) => string)
    readonly failureDetails?: (...args: A) => RollbackNoticeDetails | undefined
    readonly notify?: ActionFailureNotifier
    /** Allow rapid consecutive triggers without blocking on an in-flight call (for optimistic mutations). */
    readonly concurrent?: boolean
  },
) {
  const shellNotify = useActionFailureNotice()
  const pending = useRef(0)
  const [busy, setBusy] = useState(false)
  return { busy, run: async (...args: A): Promise<boolean> => {
    if (!options?.concurrent && pending.current > 0) return false
    pending.current += 1; setBusy(true)
    try { await action(...args); return true }
    catch (error) {
      reportUiError(name, error)
      const fallback = typeof options?.failureMessage === "function" ? options.failureMessage(...args) : options?.failureMessage
      if (fallback) (options?.notify ?? shellNotify)?.(formatRollbackReason(fallback, error, options?.failureDetails?.(...args)))
      return false
    }
    finally { pending.current = Math.max(0, pending.current - 1); setBusy(pending.current > 0) }
  } }
}

/** One controller per record of a store, so every view of a setting shares its writes and the fence its polls read. */
const controllers = new WeakMap<DataStore, Map<string, OptimisticResourceController>>()
function controllerOf(store: DataStore, key: string): OptimisticResourceController {
  let byRecord = controllers.get(store)
  if (!byRecord) controllers.set(store, byRecord = new Map())
  let controller = byRecord.get(key)
  if (!controller) byRecord.set(key, controller = createOptimisticResourceController())
  return controller
}

/** Shared optimistic controller for a `(store, kernel, resource, params)` record so sibling controls compose cleanly. */
export function optimisticResourceControllerFor<T, P>(
  store: DataStore,
  kernel: KernelId | null,
  resource: Resource<T, P>,
  params: P,
): OptimisticResourceController {
  return controllerOf(store, recordKey(kernel, resource, params))
}

/**
 * Shared optimistic resource action (Row 670): shows the predicted value before the machine answers, rolls back on refusal,
 * and surfaces a visible plain-language reason in the shell notice.
 * It never waits for the machine: a newer choice made while one is pending is sent and shown too, so nothing is disabled meanwhile.
 */
export function useOptimisticResourceAction<T, P, A extends readonly unknown[]>(
  name: string,
  options: {
    readonly resource: Resource<T, P>
    readonly kernel: KernelId | null
    readonly params: P
    readonly predict: (previous: T | undefined, ...args: A) => T | undefined
    readonly send: (...args: A) => Promise<T | void>
    readonly failureMessage?: string | ((...args: A) => string)
    readonly failureDetails?: (previous: T | undefined, ...args: A) => RollbackNoticeDetails | undefined
    readonly onFailure?: (message: string, ...args: A) => void
    readonly notify?: ActionFailureNotifier
  },
) {
  const store = useDataStore()
  const shellNotify = useActionFailureNotice()
  const controller = controllerOf(store, recordKey(options.kernel, options.resource, options.params))
  return {
    fence: controller.fence,
    run: async (...args: A): Promise<boolean> => {
      const before = store.view(options.resource, options.kernel, options.params)
      const previous = before.state === "data" ? before.data : undefined
      try { await controller.run({ store, resource: options.resource, kernel: options.kernel, params: options.params, predict: options.predict, send: options.send }, ...args); return true }
      catch (error) {
        reportUiError(name, error)
        const fallback = typeof options.failureMessage === "function" ? options.failureMessage(...args) : (options.failureMessage ?? "Couldn’t save that change")
        ;(options.notify ?? shellNotify)?.(formatRollbackReason(fallback, error, options.failureDetails?.(previous, ...args)))
        return false
      }
    },
  }
}

/**
 * Shared optimistic action over a multi-machine / multi-record resource (Row 670): resolves the target `(kernel, params)` at click time,
 * shares the store's per-record optimistic controller (instant `DataStore.predict`, automatic rollback), and surfaces a visible reason on refusal.
 */
export function useOptimisticMultiResourceAction<T, P, A extends readonly unknown[]>(
  name: string,
  options: {
    readonly resource: Resource<T, P>
    readonly target: (...args: A) => { readonly kernel: KernelId | null; readonly params: P } | null
    readonly itemKey?: (...args: A) => string
    readonly predict: (previous: T | undefined, ...args: A) => T | undefined
    readonly send: (...args: A) => Promise<T | void>
    readonly reflected?: (confirmed: T | undefined, ...args: A) => boolean
    readonly failureMessage?: string | ((...args: A) => string)
    readonly failureDetails?: (previous: T | undefined, ...args: A) => RollbackNoticeDetails | undefined
    readonly onFailure?: (message: string, ...args: A) => void
    readonly notify?: ActionFailureNotifier
  },
) {
  const store = useDataStore()
  const shellNotify = useActionFailureNotice()
  return {
    fence: (kernel: KernelId | null, params: P) => controllerOf(store, recordKey(kernel, options.resource, params)).fence(),
    run: async (...args: A): Promise<boolean> => {
      const target = options.target(...args)
      if (!target) return false
      const before = store.view(options.resource, target.kernel, target.params)
      const previous = before.state === "data" ? before.data : undefined
      const controller = controllerOf(store, recordKey(target.kernel, options.resource, target.params))
      const itemKey = options.itemKey?.(...args)
      try {
        await controller.run({ store, resource: options.resource, kernel: target.kernel, params: target.params, ...(itemKey !== undefined ? { itemKey } : {}), predict: options.predict, send: options.send, ...(options.reflected ? { reflected: options.reflected } : {}) }, ...args)
        return true
      } catch (error) {
        reportUiError(name, error)
        const fallback = typeof options.failureMessage === "function" ? options.failureMessage(...args) : (options.failureMessage ?? "Couldn’t save that change")
        const message = formatRollbackReason(fallback, error, options.failureDetails?.(previous, ...args))
        options.onFailure?.(message, ...args)
        ;(options.notify ?? shellNotify)?.(message)
        return false
      }
    },
  }
}

/**
 * Shared optimistic action for non-DataStore mutations (Row 670): applies the predicted state synchronously before the machine answers,
 * guards rapid consecutive clicks with per-key ordering so an older reply or refusal never clobbers a newer choice, rolls back cleanly,
 * and surfaces a visible plain-language reason on refusal.
 */
export function useOptimisticAction<A extends readonly unknown[], R = void>(
  name: string,
  options: {
    readonly key?: (...args: A) => string
    readonly apply: (...args: A) => void | (() => void)
    readonly send: (...args: A) => Promise<R>
    readonly onConfirmed?: (result: R, ...args: A) => void
    readonly failureMessage?: string | ((...args: A) => string)
    readonly failureDetails?: (...args: A) => RollbackNoticeDetails | undefined
    readonly notify?: ActionFailureNotifier
  },
) {
  const shellNotify = useActionFailureNotice()
  const sequences = useRef(new Map<string, number>())
  return {
    run: async (...args: A): Promise<boolean> => {
      const key = options.key ? options.key(...args) : ""
      const token = (sequences.current.get(key) ?? 0) + 1
      sequences.current.set(key, token)
      const rollback = options.apply(...args)
      try {
        const result = await options.send(...args)
        if (sequences.current.get(key) === token) options.onConfirmed?.(result, ...args)
        return true
      } catch (error) {
        reportUiError(name, error)
        if (sequences.current.get(key) === token) {
          rollback?.()
          const fallback = typeof options.failureMessage === "function" ? options.failureMessage(...args) : (options.failureMessage ?? "Couldn’t save that change")
          ;(options.notify ?? shellNotify)?.(formatRollbackReason(fallback, error, options.failureDetails?.(...args)))
        }
        return false
      }
    },
  }
}

/** An action on one of many things (a card, a row): repeated clicks on one share its pending operation, and the others run meanwhile. */
export function useKeyedAction<A extends readonly unknown[]>(
  name: string,
  keyOf: (...args: A) => string,
  action: (...args: A) => Promise<void>,
  options?: {
    readonly failureMessage?: string | ((...args: A) => string)
    readonly failureDetails?: (...args: A) => RollbackNoticeDetails | undefined
    readonly notify?: ActionFailureNotifier
  },
) {
  const shellNotify = useActionFailureNotice()
  const pending = useRef(new Set<string>())
  return { run: async (...args: A): Promise<boolean> => {
    const key = keyOf(...args)
    if (pending.current.has(key)) return false
    pending.current.add(key)
    try { await action(...args); return true }
    catch (error) {
      reportUiError(name, error)
      const fallback = typeof options?.failureMessage === "function" ? options.failureMessage(...args) : options?.failureMessage
      if (fallback) (options?.notify ?? shellNotify)?.(formatRollbackReason(fallback, error, options?.failureDetails?.(...args)))
      return false
    }
    finally { pending.current.delete(key) }
  } }
}
