// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId, Navigator } from "@chariox/terminal-domain"

export type RoomDownload = { readonly download_id: string; readonly name: string; readonly path: string }
type DownloadState = { readonly downloads: readonly RoomDownload[]; readonly revision: string }
type Reply<T> = { readonly KernelBrowser: { readonly result: T } }

export function openRoomDownloads(navigator: Navigator, kernelId: KernelId, sessionId: string, show: (downloads: readonly RoomDownload[]) => void) {
  const link = navigator.openViewLink(kernelId)
  let closed = false
  let retryTimer: ReturnType<typeof setTimeout> | null = null
  let cancelRetry: (() => void) | null = null

  const waitRetry = () => new Promise<void>(resolve => {
    if (closed) {
      resolve()
      return
    }
    const finish = () => {
      if (retryTimer !== null) {
        clearTimeout(retryTimer)
        retryTimer = null
      }
      cancelRetry = null
      resolve()
    }
    cancelRetry = finish
    retryTimer = setTimeout(finish, 1000)
  })

  const watching = (async () => {
    let previous: DownloadState | null = null
    while (!closed) {
      try {
        const wait = previous ? 10_000 : 0
        const reply: Reply<DownloadState> = await link.send({ KernelBrowser: { command: {
          op: "downloads_wait", session_id: sessionId, after: previous?.revision ?? "", wait_ms: wait,
        } } }, { timeoutMs: wait + 8_000 })
        const state = reply?.KernelBrowser?.result
        if (closed) return
        if (!state || typeof state.revision !== "string" || !Array.isArray(state.downloads)) {
          throw new Error("invalid downloads state")
        }
        const prev = previous
        previous = state
        if (prev && prev.revision !== state.revision) {
          const seen = new Set(prev.downloads.map(download => download.download_id))
          const added = state.downloads.filter(download => !seen.has(download.download_id))
          if (added.length > 0) {
            try { show(added) } catch { /* isolate callback failure so download watching continues */ }
          }
        }
      } catch {
        if (!closed) await waitRetry()
      }
    }
  })()
  return {
    watching,
    async reveal(download: RoomDownload) {
      const reply = await link.send<Reply<{ readonly native: boolean }>>({ KernelBrowser: { command: {
        op: "reveal_download", session_id: sessionId, download_id: download.download_id,
      } } }, { timeoutMs: 8_000 })
      return reply.KernelBrowser.result.native
    },
    close() {
      if (closed) return
      closed = true
      cancelRetry?.()
      void link.close().catch(() => {})
    },
  }
}
