// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lightweight initial-bundle hook for the Messages dock badge: watches only the memory-only
// `messages` kernel resource feed on connected SMS-capable kernels (zero polling, zero client code).
import { StoreAvailable } from "./use-store-availability.js"
import { createContext, useContext, useEffect, useState } from "react"
import {
  kernelSupportsMessages,
  messagesStatusResource,
  type KernelId,
  type Navigator,
  type OutlineKernel,
} from "@chariox/terminal-domain"

export const SmsKernels = createContext<ReadonlySet<KernelId>>(new Set())
export const NonSmsKernels = createContext<ReadonlySet<KernelId>>(new Set())

export function useAppVisibility() {
  const available = useContext(SmsKernels).size > 0
  const store = useContext(StoreAvailable)
  return (app: { readonly id: string }) => app.id === "store" ? store : app.id !== "messages" || available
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
      const next = new Map<KernelId, number>()
      for (const id of ids) {
        const existing = prev.get(id)
        if (existing !== undefined) next.set(id, existing)
      }
      return next
    })
    setNonSmsIds(prev => {
      const next = new Set<KernelId>()
      for (const id of ids) {
        if (prev.has(id)) next.add(id)
      }
      return next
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

  const capable = new Set(kernels.filter(k => kernelSupportsMessages(k) && counts.has(k.id)).map(k => k.id))
  const nonSms = new Set(kernels.filter(k => kernelSupportsMessages(k) && nonSmsIds.has(k.id)).map(k => k.id))
  let total = 0
  for (const id of capable) total += counts.get(id) ?? 0
  const hasUnread = (id: KernelId) => capable.has(id) && (counts.get(id) ?? 0) > 0
  return { capable, nonSms, total, hasUnread }
}
