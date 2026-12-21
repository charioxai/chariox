// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useMemo, useRef, useState } from "react"
import { plainFailureText } from "@chariox/terminal-domain"
import { filesFolderResource, type FolderListing, type KernelFiles } from "@chariox/terminal-domain/files"

import { useHolders } from "../../data/use-resource.js"

export interface FolderRead {
  readonly listing: FolderListing | null
  readonly refusal: string | null
}

export const pendingFolder: FolderRead = { listing: null, refusal: null }
export const folderLoading = (read: FolderRead): boolean => read.listing === null && read.refusal === null

/**
 * The folders the Files view keeps open. A folder is read and watched while it is in `paths` and
 * dropped when it leaves, so opening one folder reads that one and not the others again. What they show is the data layer's.
 */
export function useFolders(files: KernelFiles, paths: readonly string[]): ReadonlyMap<string, FolderRead> {
  const watching = useRef<{ readonly files: KernelFiles; readonly stops: Map<string, () => void> }>({ files, stops: new Map() })
  const [refused, setRefused] = useState<{ readonly files: KernelFiles; readonly paths: ReadonlyMap<string, string> }>({ files, paths: new Map() })
  const key = paths.join("\0")
  useEffect(() => {
    if (watching.current.files !== files) {
      for (const stop of watching.current.stops.values()) stop()
      watching.current = { files, stops: new Map() }
    }
    const { stops } = watching.current
    for (const [path, stop] of stops) {
      if (paths.includes(path)) continue
      stop()
      stops.delete(path)
      setRefused(previous => {
        if (previous.files !== files || !previous.paths.has(path)) return previous
        const paths = new Map(previous.paths)
        paths.delete(path)
        return { files, paths }
      })
    }
    for (const path of paths) {
      if (stops.has(path)) continue
      let live = true
      files.list(path).catch(error => {
        if (!live) return
        console.debug("[terminal-os] files.list", error)
        const words = plainFailureText(error, "This folder could not be opened.")
        setRefused(previous => ({ files, paths: new Map(previous.files === files ? previous.paths : []).set(path, words) }))
      })
      const stopWatching = files.watchFolder(path)
      stops.set(path, () => { live = false; stopWatching() })
    }
  }, [files, key])
  useEffect(() => () => { for (const stop of watching.current.stops.values()) stop(); watching.current.stops.clear() }, [])
  const held = useHolders(filesFolderResource)
  const byParam = useMemo(() => {
    const map = new Map<string, FolderListing>()
    for (const each of held) if (each.kernel === files.kernelId) map.set(each.params, each.data)
    return map
  }, [held, files.kernelId])
  const stable = useRef(new Map<string, FolderRead>())
  const reads = new Map<string, FolderRead>()
  for (const path of paths) {
    const listing = byParam.get(JSON.stringify([path])) ?? null
    const refusal = refused.files === files ? refused.paths.get(path) ?? null : null
    const previous = stable.current.get(path)
    const read = previous && previous.listing === listing && previous.refusal === refusal ? previous : { listing, refusal }
    stable.current.set(path, read)
    reads.set(path, read)
  }
  for (const path of stable.current.keys()) if (!reads.has(path)) stable.current.delete(path)
  return reads
}
