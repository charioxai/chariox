// SPDX-License-Identifier: AGPL-3.0-only
// Lightweight initial-bundle hook for the Messages dock badge: watches only the memory-only
// `messages` kernel resource feed on connected SMS-capable kernels (zero polling, zero client code).
import { StoreAvailable } from "./use-store-availability.js"
import { createContext, useCallback, useContext, useEffect, useRef, useState } from "react"
import {
  kernelSupportsMessages,
  messagesStatusResource,
  type KernelId,
  type Navigator,
  type OutlineKernel,
} from "@chariox/terminal-domain"

const EMPTY_KERNEL_SET: ReadonlySet<KernelId> = new Set()

function sameKernelIdSet(a: ReadonlySet<KernelId>, b: ReadonlySet<KernelId>): boolean {
  if (a === b) return true
  if (a.size !== b.size) return false
  for (const id of a) if (!b.has(id)) return false
  return true
}

export const SmsKernels = createContext<ReadonlySet<KernelId>>(EMPTY_KERNEL_SET)
export const NonSmsKernels = createContext<ReadonlySet<KernelId>>(EMPTY_KERNEL_SET)

export function useAppVisibility() {
  const available = useContext(SmsKernels).size > 0
  const store = useContext(StoreAvailable)
  return useCallback((app: { readonly id: string }) => app.id === "store" ? store : app.id !== "messages" || available, [available, store])
}

export function useMessagesUnread(
  navigator: Pick<Navigator, "watchKernelResource"> | undefined,
  kernels: readonly OutlineKernel[],
) {
  const [counts, setCounts] = useState<ReadonlyMap<KernelId, number>>(new Map())
  const [nonSmsIds, setNonSmsIds] = useState<ReadonlySet<KernelId>>(new Set())
  const eligible = kernels
    .filter(kernelSupportsMessages)
    .map(k => k.id)
    .join("\n")

  useEffect(() => {
    if (!navigator) {
      setCounts(prev => prev.size === 0 ? prev : new Map())
      setNonSmsIds(prev => prev.size === 0 ? prev : new Set())
      return
    }
    let closed = false
    const ids = eligible.split("\n").filter(Boolean) as KernelId[]
    setCounts(prev => {
      if (prev.size === 0) return prev
      const next = new Map<KernelId, number>()
      for (const id of ids) {
        const existing = prev.get(id)
        if (existing !== undefined) next.set(id, existing)
      }
      return next.size === prev.size ? prev : next
    })
    setNonSmsIds(prev => {
      if (prev.size === 0) return prev
      const next = new Set<KernelId>()
      for (const id of ids) {
        if (prev.has(id)) next.add(id)
      }
      return next.size === prev.size ? prev : next
    })
    const stops = ids.map(kernelId =>
      navigator.watchKernelResource(kernelId, messagesStatusResource, undefined, {}, status => {
        if (closed) return
        if (!status.sms_capable) {
          setNonSmsIds(prev => {
            if (prev.has(kernelId)) return prev
            const next = new Set(prev)
            next.add(kernelId)
            return next
          })
          setCounts(prev => {
            if (!prev.has(kernelId)) return prev
            const next = new Map(prev)
            next.delete(kernelId)
            return next
          })
          return
        }
        setNonSmsIds(prev => {
          if (!prev.has(kernelId)) return prev
          const next = new Set(prev)
          next.delete(kernelId)
          return next
        })
        setCounts(prev => {
          const count = Number.isFinite(status.unread_count) ? Math.max(0, Math.floor(status.unread_count)) : 0
          if (prev.get(kernelId) === count) return prev
          const next = new Map(prev)
          next.set(kernelId, count)
          return next
        })
      }),
    )
    return () => {
      closed = true
      for (const stop of stops) stop()
    }
  }, [navigator, eligible])

  const capableRef = useRef<ReadonlySet<KernelId>>(EMPTY_KERNEL_SET)
  const nonSmsRef = useRef<ReadonlySet<KernelId>>(EMPTY_KERNEL_SET)
  const nextCapableIds: KernelId[] = []
  const nextNonSmsIds: KernelId[] = []
  for (const k of kernels) {
    if (!kernelSupportsMessages(k)) continue
    if (counts.has(k.id)) nextCapableIds.push(k.id)
    if (nonSmsIds.has(k.id)) nextNonSmsIds.push(k.id)
  }
  const nextCapable = nextCapableIds.length === 0 ? EMPTY_KERNEL_SET : new Set(nextCapableIds)
  if (!sameKernelIdSet(capableRef.current, nextCapable)) capableRef.current = nextCapable
  const capable = capableRef.current

  const nextNonSms = nextNonSmsIds.length === 0 ? EMPTY_KERNEL_SET : new Set(nextNonSmsIds)
  if (!sameKernelIdSet(nonSmsRef.current, nextNonSms)) nonSmsRef.current = nextNonSms
  const nonSms = nonSmsRef.current

  let total = 0
  for (const id of capable) total += counts.get(id) ?? 0
  const hasUnread = (id: KernelId) => capable.has(id) && (counts.get(id) ?? 0) > 0
  return { capable, nonSms, total, hasUnread }
}
