// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react"
import type { FilesRegistryApi, KernelId, Navigator } from "@chariox/terminal-domain"
import { openRoomDownloads } from "@chariox/ui-web-platform/room-downloads"
import { useAction } from "./data/use-action.js"
import { loadWindows } from "./programs/program-windows-chunk.js"
import type { FilesView } from "./programs/files/files-state.js"
import { previewFormat } from "./programs/files/file-viewer-shared.js"
import { reportBackgroundReadError } from "./ui-error.js"

export type DownloadAnnouncement = {
  readonly key: string
  readonly name: string
  readonly reveal: () => void
  readonly open?: () => void
}

/** What the shell offers a Room's download notices: add one, and take back every notice of a Room that has gone. */
export type DownloadAnnouncements = {
  readonly announce: (notice: DownloadAnnouncement) => void
  readonly retract: (keys: ReadonlySet<string>) => void
}

export const DownloadAnnouncementContext = createContext<DownloadAnnouncements | null>(null)

/** The shell's queue of download notices: one toast at a time, eight seconds each, a notice never shown twice. */
export function useDownloadQueue() {
  const [downloads, setDownloads] = useState<readonly DownloadAnnouncement[]>([])
  const announced = useRef(new Set<string>())
  const announce = useCallback((download: DownloadAnnouncement) => {
    const seen = announced.current
    if (seen.has(download.key)) return
    seen.add(download.key)
    if (seen.size > 1000) seen.delete(seen.values().next().value!)
    setDownloads(current => [...current, download])
  }, [])
  // The actions of a notice belong to the Room that announced it: when that Room goes, its queued notices go with it, and
  // the same download may be announced again if the Room's feed starts anew.
  const retract = useCallback((keys: ReadonlySet<string>) => {
    for (const key of keys) announced.current.delete(key)
    setDownloads(current => current.filter(item => !keys.has(item.key)))
  }, [])
  const dismiss = useCallback((key: string) => setDownloads(current => current.filter(item => item.key !== key)), [])
  const current = downloads[0]
  useEffect(() => {
    if (!current) return
    const timeout = setTimeout(() => dismiss(current.key), 8000)
    return () => clearTimeout(timeout)
  }, [current, dismiss])
  const api = useMemo<DownloadAnnouncements>(() => ({ announce, retract }), [announce, retract])
  return { current, dismiss, api }
}

export function useDownloadAnnouncements(navigator: Navigator, kernelId: KernelId, roomId: string, files: FilesRegistryApi | undefined, enabled: boolean, openFiles: (path: string, view: FilesView) => void) {
  const announcements = useContext(DownloadAnnouncementContext)
  const open = useRef(openFiles)
  open.current = openFiles
  const reveal = useAction("browser-download.reveal", async (native: () => Promise<boolean>, path: string) => {
    if (!await native()) open.current(path, "finder")
  })
  const run = useRef(reveal.run)
  run.current = reveal.run
  useEffect(() => {
    if (!enabled || !announcements || !files) return
    let live = true
    const mine = new Set<string>()
    const model = files.forKernel(kernelId)
    const subscription = openRoomDownloads(navigator, kernelId, roomId, downloads => {
      void (async () => {
        const { detectFormat } = await loadWindows()
        for (const download of downloads) {
          const opened = await model.open(download.path, detectFormat).catch(error => {
            if (live) reportBackgroundReadError("browser-download.format", error)
            return null
          })
          if (!live) return
          // Open is offered for what the Files editor can show, within the viewer's own size limits (text, Markdown, image, PDF).
          const format = opened ? previewFormat(opened).kind : null
          const key = `${kernelId}:${download.download_id}`
          mine.add(key)
          announcements.announce({
            key, name: download.name,
            reveal: () => { if (live) void run.current(() => subscription.reveal(download), download.path) },
            ...(format === "text" || format === "markdown" || format === "image" || format === "pdf" ? { open: () => { if (live) open.current(download.path, "editor") } } : {}),
          })
        }
      })()
    })
    void subscription.watching.catch(error => { if (live) reportBackgroundReadError("browser-download.feed", error) })
    return () => { live = false; subscription.close(); announcements.retract(mine) }
  }, [announcements, navigator, kernelId, roomId, files, enabled])
}
