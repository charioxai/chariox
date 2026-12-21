// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState } from "react"
import { FileMissing, filesExistenceResource, type KernelFiles } from "@chariox/terminal-domain"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"

/** After a check that could not be answered (a relay interruption, a timeout) the reference asks again after these delays, the last repeating. */
export const fileExistenceRetryMs: readonly number[] = [1_000, 2_000, 4_000, 8_000, 16_000, 30_000]
const retryLimit = 24
const inFlight = new WeakMap<KernelFiles, Map<string, Promise<boolean>>>()

function statOnce(files: KernelFiles, path: string): Promise<boolean> {
  let pending = inFlight.get(files)
  if (!pending) {
    pending = new Map()
    inFlight.set(files, pending)
  }
  const existing = pending.get(path)
  if (existing) return existing
  const request = files.stat(path).then(
    () => true,
    error => {
      if (error instanceof FileMissing) return false
      throw error
    },
  ).finally(() => {
    if (pending!.get(path) === request) pending!.delete(path)
  })
  pending.set(path, request)
  return request
}

export function useFileExistence(files: KernelFiles, path: string): boolean {
  const store = useDataStore()
  const view = useResource(filesExistenceResource, files.kernelId, { path })
  // The data layer keeps a bounded number of verdicts and may drop one; a reference that earned its own verdict keeps it while it is mounted.
  const identity = `${files.kernelId}\n${path}`
  const [earned, setEarned] = useState<{ readonly identity: string; readonly exists: boolean } | null>(null)
  useEffect(() => {
    let live = true
    let timer: ReturnType<typeof setTimeout> | undefined
    const record = (exists: boolean) => {
      if (!live) return
      setEarned(previous => previous?.identity === identity && previous.exists === exists ? previous : { identity, exists })
      const current = store.view(filesExistenceResource, files.kernelId, { path })
      if (current.state !== "data" || current.data !== exists) {
        store.put(filesExistenceResource, files.kernelId, { path }, exists)
      }
    }
    const check = (attempt: number) => {
      void statOnce(files, path).then(record, () => {
        if (!live) return
        // Only a missing file is a verdict. A failure to ask leaves the path plain for now and asks again, until the reference goes away.
        if (attempt === 0) console.debug("Transcript file existence could not be verified.")
        if (attempt < retryLimit) timer = setTimeout(() => check(attempt + 1), fileExistenceRetryMs[Math.min(attempt, fileExistenceRetryMs.length - 1)])
      })
    }
    // A streaming reply can change the candidate until the path is complete.
    timer = setTimeout(() => check(0), 150)
    return () => { live = false; clearTimeout(timer) }
  }, [files, path, store, identity])
  return earned?.identity === identity ? earned.exists : view.state === "data" && view.data
}
