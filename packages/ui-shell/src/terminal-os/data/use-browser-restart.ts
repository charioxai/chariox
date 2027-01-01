// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useRef, useState } from "react"
import { browserRestartRequest, kernelSupportsBrowserRestart, type KernelId, type OutlineKernel } from "@chariox/terminal-domain"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { useKeyedAction } from "./use-action.js"

export type BrowserRestartMode = "start" | "restart"
export type BrowserRestartProgress = "starting" | "started" | "restarting" | "restarted"
export type AppsBrowserAvailability = "ready" | "connecting" | "unreachable" | "unsupported"

/** Whether the selected machine's browser controls are ready, still connecting, unreachable, or unsupported by a connected machine. */
export function appsBrowserAvailability(
  kernels: readonly OutlineKernel[],
  selected: OutlineKernel | null | undefined,
  host: RoomBrowserHost | undefined,
): AppsBrowserAvailability {
  const target = selected ? (kernels.find(kernel => kernel.id === selected.id) ?? selected) : null
  if (!target) return "unreachable"
  const state = target.connectivity.state
  if (state === "connecting" || state === "unknown") return "connecting"
  if (state === "connected") {
    return host && !target.shared && kernelSupportsBrowserRestart(target) ? "ready" : "unsupported"
  }
  if (state === "needs-update") return "unsupported"
  return "unreachable"
}

/** Start or restart a machine's browser (row 548, row 2586): the kernel answers once Chrome and its display are up. The link to the kernel is held for that one request. */
export function useBrowserRestart(host: RoomBrowserHost | undefined) {
  const [progress, setProgress] = useState<ReadonlyMap<KernelId, BrowserRestartProgress>>(new Map())
  const mountedRef = useRef(true)
  const openLinksRef = useRef<Set<{ close(): Promise<void> }>>(new Set())

  useEffect(() => {
    mountedRef.current = true
    const openLinks = openLinksRef.current
    return () => {
      mountedRef.current = false
      for (const link of openLinks) void link.close().catch(() => {})
      openLinks.clear()
    }
  }, [])

  const mark = useCallback((id: KernelId, value: BrowserRestartProgress | null) => {
    if (!mountedRef.current) return
    setProgress(previous => {
      const next = new Map(previous)
      if (value) next.set(id, value)
      else next.delete(id)
      return next
    })
  }, [])
  const clear = useCallback((id: KernelId) => mark(id, null), [mark])
  const action = useKeyedAction("apps.browser-restart", (id: KernelId, _mode?: BrowserRestartMode) => id, async (id: KernelId, mode: BrowserRestartMode = "restart") => {
    if (!host || !mountedRef.current) return
    mark(id, mode === "start" ? "starting" : "restarting")
    const link = host.open(id)
    openLinksRef.current.add(link)
    try {
      const client = await link.client
      if (!mountedRef.current) return
      await client.send(browserRestartRequest, { timeoutMs: 90_000, retryOnTimeout: false })
      mark(id, mode === "start" ? "started" : "restarted")
    } catch (error) {
      mark(id, null)
      throw error
    } finally {
      if (openLinksRef.current.delete(link)) {
        await link.close().catch(() => {})
      }
    }
  })
  return { progress, restart: action.run, clear }
}
