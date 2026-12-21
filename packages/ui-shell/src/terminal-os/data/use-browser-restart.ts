// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, useState } from "react"
import { browserRestartRequest, type KernelId } from "@chariox/terminal-domain"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { useKeyedAction } from "./use-action.js"

export type BrowserRestartProgress = "restarting" | "restarted"

/** Restart a machine's browser (row 548): the kernel answers once Chrome and its display are up again. The link to the kernel is held for that one request. */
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

  const mark = (id: KernelId, value: BrowserRestartProgress | null) => {
    if (!mountedRef.current) return
    setProgress(previous => {
      const next = new Map(previous)
      if (value) next.set(id, value)
      else next.delete(id)
      return next
    })
  }
  const action = useKeyedAction("apps.browser-restart", (id: KernelId) => id, async (id: KernelId) => {
    if (!host || !mountedRef.current) return
    mark(id, "restarting")
    const link = host.open(id)
    openLinksRef.current.add(link)
    try {
      const client = await link.client
      if (!mountedRef.current) return
      await client.send(browserRestartRequest, { timeoutMs: 90_000, retryOnTimeout: false })
      mark(id, "restarted")
    } catch (error) {
      mark(id, null)
      throw error
    } finally {
      if (openLinksRef.current.delete(link)) {
        await link.close().catch(() => {})
      }
    }
  })
  return { progress, restart: action.run }
}
