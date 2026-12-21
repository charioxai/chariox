// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, useEffect, useState } from "react"
import type { KernelId, Navigator, OutlineKernel } from "@chariox/terminal-domain"
import { pollWhileVisible } from "../visible-poll.js"

export const StoreAvailable = createContext(false)

// The machine checks signatures, expiry and its own registry settings. A remembered
// catalog can keep a window open but does not prove a registry is still reachable.
export function useReachableStores(navigator: Pick<Navigator, "requestKernel">, machines: readonly OutlineKernel[]) {
  const eligible = machines.filter(machine => !machine.shared && machine.connectivity.state === "connected")
    .map(machine => machine.id).join("\n")
  const [available, setAvailable] = useState<ReadonlySet<KernelId>>(new Set())
  useEffect(() => {
    let closed = false
    const ids = eligible.split("\n").filter(Boolean) as KernelId[]
    setAvailable(previous => previous.size ? new Set([...previous].filter(id => ids.includes(id))) : previous)
    const stops = ids.map(id => pollWhileVisible(async () => {
      let reachable = false
      try {
        const { listStoreApps } = await import("@chariox/terminal-domain/app-store")
        if (closed) return
        const catalog = await listStoreApps(request => navigator.requestKernel(id, request))
        reachable = !!catalog.storeUrl && !catalog.notConfiguredMessage
      } finally {
        if (!closed) setAvailable(previous => {
          if (previous.has(id) === reachable) return previous
          const next = new Set(previous)
          if (reachable) next.add(id)
          else next.delete(id)
          return next
        })
      }
    }, { intervalMs: 60_000 }))
    return () => { closed = true; for (const stop of stops) stop() }
  }, [navigator, eligible])
  return machines.filter(machine => !machine.shared && machine.connectivity.state === "connected" && available.has(machine.id))
}
