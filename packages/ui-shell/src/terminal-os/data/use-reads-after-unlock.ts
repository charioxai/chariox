// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Reads that a locked screen refused are asked again after the unlock; Messages, Phone and Contacts share this.
import { useCallback, useEffect, useRef } from "react"
import { deviceLockRefusal, deviceLockResource, type KernelId } from "@chariox/terminal-domain"
import { useOptionalResource } from "./use-resource.js"

export const refusedByLock = (error: unknown) => deviceLockRefusal(error).code === "device_locked"

/**
 * Reads the machine refused because its screen was locked. The lock screen covers the window meanwhile, so nothing is said here:
 * the first unlock, with or without a PIN, asks for the same things again.
 */
export function useReadsAfterUnlock(client: { readonly kernelId: KernelId } | null) {
  const lock = useOptionalResource(deviceLockResource, client?.kernelId ?? null, undefined)
  const locked = lock.state === "data" && lock.data.locked && lock.data.enforced_for_client
  const wasLocked = useRef(locked), unlocks = useRef(0)
  const refused = useRef(new Map<string, () => void>()), latestClient = useRef(client)
  latestClient.current = client
  useEffect(() => () => { refused.current.clear() }, [client])
  useEffect(() => {
    const unlocked = wasLocked.current && !locked
    wasLocked.current = locked
    if (!unlocked) return
    unlocks.current += 1
    const again = [...refused.current.values()]
    refused.current.clear()
    for (const read of again) read()
  }, [locked])
  /** Starts a read; the returned function tells whether its failure was the lock's and, if so, keeps the read for the unlock. */
  return useCallback((name: string, read: () => void) => {
    const startedAt = unlocks.current, startedBy = latestClient.current
    return (error: unknown): boolean => {
      if (!refusedByLock(error)) return false
      // A new connection has already asked for everything itself.
      if (latestClient.current !== startedBy) return true
      // A refusal that arrives after the unlock answers a request from before it.
      if (unlocks.current !== startedAt) read()
      else refused.current.set(name, read)
      return true
    }
  }, [])
}
