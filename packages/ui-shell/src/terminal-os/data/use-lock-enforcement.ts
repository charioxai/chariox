// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lock enforcement stays active even before a lock screen or its controls load.
import { useEffect, useMemo, useRef } from "react"
import {
  deviceLockRequest,
  deviceLockResource,
  kernelRefusesDeviceLock,
  kernelSupportsDeviceLock,
  startKernelDeviceLock,
  type DeviceLockState,
  type KernelId,
  type Navigator,
  type OutlineKernel,
} from "@chariox/terminal-domain"
import { useDataStore } from "./data-context.js"
import { useHolders } from "./use-resource.js"

export const lockFeedParams = Object.freeze({ area: "lock" })

/** Sends a lock-screen device action (`pause_sound`, `resume_sound`, `talk_to`, …) through the data layer. */
export function sendDeviceLockAction(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  payload: Parameters<typeof deviceLockRequest>[0],
) {
  return navigator.requestKernel(kernelId, deviceLockRequest(payload) as unknown as Record<string, unknown>)
}

/** Watches `device_area { area: "lock" }` for every known >= 1040 kernel and returns the locked device screen, keeping the overlay closed-fail across temporary reconnects and resyncing on visibility/focus/online wake (Row 3294). */
export function useEnforcedDeviceLock(
  navigator: Navigator,
  outline: readonly OutlineKernel[],
): { readonly kernel: OutlineKernel; readonly state: DeviceLockState } | null {
  const store = useDataStore()
  const holders = useHolders(deviceLockResource)
  const knownCapableRef = useRef<Set<string>>(new Set())

  const capable = useMemo(() => {
    const known = knownCapableRef.current
    const heldIds = new Set(holders.map(entry => entry.kernel).filter((id): id is KernelId => Boolean(id)))
    for (const kernel of outline) {
      if (kernelSupportsDeviceLock(kernel) || heldIds.has(kernel.id)) known.add(kernel.id)
      else if (kernelRefusesDeviceLock(kernel)) known.delete(kernel.id)
    }
    return outline.filter(kernel => !kernelRefusesDeviceLock(kernel) && (kernelSupportsDeviceLock(kernel) || known.has(kernel.id) || heldIds.has(kernel.id)))
  }, [outline, holders])
  const capableKey = capable.map(kernel => kernel.id).join("\n")

  useEffect(() => {
    if (capable.length === 0) return
    const stops = capable.map(kernel => navigator.watchKernelResource(
      kernel.id,
      deviceLockResource,
      undefined,
      lockFeedParams,
      () => {},
    ))

    // Row 3294: zero polling at rest; resync once whenever the page wakes, gains focus, or comes online
    // so a push missed while the screen was dark can never leave the kiosk stuck without GLASS_LOCK_MARK.
    let active = true
    const inFlight = new Set<string>()
    const lastResyncAt = new Map<string, number>()
    const seenView = new Map<string, unknown>()
    const lockVersion = new Map<string, number>()
    for (const kernel of capable) {
      seenView.set(kernel.id, store.view(deviceLockResource, kernel.id, undefined))
      lockVersion.set(kernel.id, 0)
    }
    const unsubscribe = store.subscribe(() => {
      for (const kernel of capable) {
        const current = store.view(deviceLockResource, kernel.id, undefined)
        if (current !== seenView.get(kernel.id)) {
          seenView.set(kernel.id, current)
          lockVersion.set(kernel.id, (lockVersion.get(kernel.id) ?? 0) + 1)
        }
      }
    })
    const RESYNC_COOLDOWN_MS = 1_000
    const resyncAll = () => {
      if (!active) return
      const now = Date.now()
      for (const kernel of capable) {
        if (inFlight.has(kernel.id)) continue
        const last = lastResyncAt.get(kernel.id) ?? 0
        if (now - last < RESYNC_COOLDOWN_MS) continue
        inFlight.add(kernel.id)
        lastResyncAt.set(kernel.id, now)
        const sentVersion = lockVersion.get(kernel.id) ?? 0
        const sentView = store.view(deviceLockResource, kernel.id, undefined)
        const sentConfirmedAt = store.confirmedAt(deviceLockResource, kernel.id, undefined)
        const sentRevision = store.revision(deviceLockResource, kernel.id, undefined)
        const api = startKernelDeviceLock(request => navigator.requestKernel(kernel.id, request as unknown as Record<string, unknown>))
        void api.status()
          .then(next => {
            if (!active) return
            if (
              (lockVersion.get(kernel.id) ?? 0) !== sentVersion
              || store.view(deviceLockResource, kernel.id, undefined) !== sentView
              || store.confirmedAt(deviceLockResource, kernel.id, undefined) !== sentConfirmedAt
              || store.revision(deviceLockResource, kernel.id, undefined) !== sentRevision
            ) {
              return
            }
            store.put(deviceLockResource, kernel.id, undefined, next)
          })
          .catch(() => {})
          .finally(() => { inFlight.delete(kernel.id) })
      }
    }
    const onVisibility = () => {
      if (typeof document !== "undefined" && !document.hidden) resyncAll()
    }
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibility)
    }
    if (typeof window !== "undefined") {
      window.addEventListener("focus", resyncAll)
      window.addEventListener("online", resyncAll)
      window.addEventListener("pageshow", resyncAll)
    }

    return () => {
      active = false
      unsubscribe()
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibility)
      }
      if (typeof window !== "undefined") {
        window.removeEventListener("focus", resyncAll)
        window.removeEventListener("online", resyncAll)
        window.removeEventListener("pageshow", resyncAll)
      }
      for (const stop of stops) stop()
    }
  }, [navigator, store, capableKey])

  return useMemo(() => {
    for (const kernel of capable) {
      const holder = holders.find(entry => entry.kernel === kernel.id)
      const lock = holder?.data
      if (lock && lock.locked && lock.enforced_for_client) {
        return { kernel, state: lock }
      }
    }
    return null
  }, [capable, holders])
}

/** The machine whose own screen shows this page; null in a browser elsewhere. */
export function useOwnScreenKernel(outline: readonly OutlineKernel[]): OutlineKernel | null {
  const holders = useHolders(deviceLockResource)
  return useMemo(() => outline.find(kernel => (
    holders.some(entry => entry.kernel === kernel.id && entry.data?.enforced_for_client === true)
  )) ?? null, [outline, holders])
}

/**
 * Row 1484: true when this client's own enforced device screen is physically blanked (DPMS Off),
 * independent of whether a PIN lock is active. Remote viewers always have `enforced_for_client === false`.
 */
export function useEnforcedScreenBlanked(outline: readonly OutlineKernel[]): boolean {
  const holders = useHolders(deviceLockResource)
  return useMemo(() => {
    for (const kernel of outline) {
      const lock = holders.find(entry => entry.kernel === kernel.id)?.data
      if (lock && lock.enforced_for_client && lock.screen_blanked) return true
    }
    return false
  }, [outline, holders])
}

/**
 * Row 2544: brief kernel-owned press-to-talk refusal (e.g. "Talk is already open.", "Finish the call to talk.")
 * shown on the open screen or over an active call until the kernel clears `talk`.
 */
export function useEnforcedDeviceTalkNotice(outline: readonly OutlineKernel[]): string | null {
  const holders = useHolders(deviceLockResource)
  return useMemo(() => {
    for (const kernel of outline) {
      const lock = holders.find(entry => entry.kernel === kernel.id)?.data
      const answer = lock?.enforced_for_client && lock.talk?.state === "failed"
        ? lock.talk.answer?.trim()
        : undefined
      if (answer) return answer
    }
    return null
  }, [outline, holders])
}

/**
 * Engages the kernel-owned device lock (row 1156) when either:
 * 1. The hardware Power key reaches the shell (`KeyboardEvent.key === "Power"`), or
 * 2. The user is idle on this device screen for `auto_lock_secs` (with or without a PIN configured). A kiosk phone's
 *    kernel counts that time itself (row 1524): its compositor also sees the use of web pages and Apps, which this page
 *    does not, and it knows of calls and videos.
 * Zero polling: uses one resettable timer driven by passive user activity events.
 */
export function useDeviceAutoLock(
  navigator: Navigator,
  outline: readonly OutlineKernel[],
  kiosk: boolean,
): void {
  const store = useDataStore()
  const holders = useHolders(deviceLockResource)

  const target = useMemo(() => {
    for (const kernel of outline) {
      if (!kernelSupportsDeviceLock(kernel)) continue
      const lock = holders.find(entry => entry.kernel === kernel.id)?.data
      if (lock && lock.enforced_for_client && !lock.locked) {
        return { kernelId: kernel.id, autoLockSecs: lock.auto_lock_secs ?? null }
      }
    }
    return null
  }, [outline, holders])

  const targetKernelId = target?.kernelId ?? null
  const autoLockSecs = kiosk ? null : target?.autoLockSecs ?? null

  useEffect(() => {
    if (!targetKernelId) return
    let locking = false
    const engageLock = () => {
      if (locking) return
      locking = true
      const api = startKernelDeviceLock(request => navigator.requestKernel(targetKernelId, request as unknown as Record<string, unknown>))
      void api.lock()
        .then(next => { store.put(deviceLockResource, targetKernelId, undefined, next) })
        .catch(() => {})
        .finally(() => { locking = false })
    }

    let timer: ReturnType<typeof setTimeout> | null = null
    const armIdleTimer = () => {
      if (timer !== null) clearTimeout(timer)
      timer = null
      if (autoLockSecs && autoLockSecs > 0) {
        timer = setTimeout(engageLock, autoLockSecs * 1000)
      }
    }

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Power") {
        // Row 2429: on a kiosk phone, kiosk_screen.py and the kernel evdev watcher own Power so a
        // double press can talk without locking; never lock immediately on press-1 keydown here.
        if (kiosk) return
        event.preventDefault()
        engageLock()
        return
      }
      armIdleTimer()
    }
    const onActivity = () => { armIdleTimer() }

    armIdleTimer()
    document.addEventListener("keydown", onKeyDown)
    document.addEventListener("pointerdown", onActivity, { passive: true })
    document.addEventListener("touchstart", onActivity, { passive: true })
    document.addEventListener("wheel", onActivity, { passive: true })

    return () => {
      if (timer !== null) clearTimeout(timer)
      document.removeEventListener("keydown", onKeyDown)
      document.removeEventListener("pointerdown", onActivity)
      document.removeEventListener("touchstart", onActivity)
      document.removeEventListener("wheel", onActivity)
    }
  }, [navigator, store, targetKernelId, autoLockSecs, kiosk])
}
