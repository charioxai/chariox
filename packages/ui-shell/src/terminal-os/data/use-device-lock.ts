// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel-feed subscription and actions for Row 1013 (Device Lock Screen).
// Watches `device_area { area: "lock" }` only on connected protocol >= 1040 kernels — zero polling.
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import {
  deviceLockRefusal,
  deviceLockResource,
  kernelRefusesDeviceLock,
  kernelSupportsDeviceLock,
  phoneStatusResource,
  startKernelDeviceLock,
  type CallSnapshot,
  type ClientStorage,
  type DeviceLockRefusal,
  type DeviceLockState,
  type KernelId,
  type Navigator,
  type OutlineKernel,
} from "@chariox/terminal-domain"
import { createKernelPhoneClient } from "@chariox/terminal-domain/phone"
import { loadDeviceLockKernel, saveDeviceLockKernel } from "@chariox/terminal-os-model"
import { reportUiError } from "../ui-error.js"
import { useDataStore } from "./data-context.js"
import { useAction, useKeyedAction } from "./use-action.js"
import { useHolders, useOptionalResource, useResource } from "./use-resource.js"
import { lockFeedParams } from "./use-lock-enforcement.js"

export interface DeviceLockMutationResult {
  readonly ok: boolean
  readonly state?: DeviceLockState
  readonly refusal?: DeviceLockRefusal
}

export interface DeviceLockController {
  readonly state: DeviceLockState | null
  readonly loading: boolean
  readonly busy: boolean
  readonly error: string | null
  readonly refresh: () => Promise<void>
  readonly lock: () => Promise<DeviceLockMutationResult>
  readonly unlock: (pin: string) => Promise<DeviceLockMutationResult>
  /** Starts or stops listening on the locked screen. It never makes the PIN field wait. */
  readonly talk: (on: boolean) => Promise<DeviceLockMutationResult>
  readonly setTalkWhileLocked: (on: boolean) => Promise<DeviceLockMutationResult>
  readonly setHeyPhoneWhileLocked: (on: boolean) => Promise<DeviceLockMutationResult>
  readonly setPin: (params: { readonly currentPin?: string; readonly newPin: string }) => Promise<DeviceLockMutationResult>
  readonly clearPin: (currentPin: string) => Promise<DeviceLockMutationResult>
  readonly setAutoLock: (seconds: number | null) => Promise<DeviceLockMutationResult>
}

/** Chooses the active >= 1040 kernel for Settings → Lock screen, retaining it across temporary reconnects and reloads. */
export function useDeviceLockHost(
  outline: readonly OutlineKernel[],
  storage: ClientStorage,
  principal: string | null,
): {
  readonly kernels: readonly OutlineKernel[]
  readonly kernel: OutlineKernel | null
  readonly choose: (id: KernelId) => void
} {
  const holders = useHolders(deviceLockResource)
  const [selectedId, setSelectedId] = useState<string | null>(() => (
    principal ? loadDeviceLockKernel(storage, principal) ?? null : null
  ))
  const knownCapableRef = useRef<Set<string>>(new Set())
  const stickySelectedRef = useRef<string | null>(null)

  const kernels = useMemo(() => {
    const known = knownCapableRef.current
    const heldIds = new Set(holders.map(entry => entry.kernel).filter((id): id is KernelId => Boolean(id)))
    for (const kernel of outline) {
      if (kernelSupportsDeviceLock(kernel) || heldIds.has(kernel.id)) known.add(kernel.id)
      else if (kernelRefusesDeviceLock(kernel)) known.delete(kernel.id)
    }
    return outline.filter(kernel => (
      !kernelRefusesDeviceLock(kernel)
      && (kernelSupportsDeviceLock(kernel) || known.has(kernel.id) || heldIds.has(kernel.id) || kernel.id === selectedId)
    ))
  }, [outline, holders, selectedId])

  const kernel = useMemo(() => {
    if (kernels.length === 0) return null
    const preferred = selectedId ?? stickySelectedRef.current
    if (preferred) {
      const found = kernels.find(entry => entry.id === preferred)
      if (found) return found
    }
    const next = kernels[0] ?? null
    if (next) stickySelectedRef.current = next.id
    return next
  }, [kernels, selectedId])

  const choose = useCallback((id: KernelId) => {
    stickySelectedRef.current = id
    setSelectedId(id)
    if (!principal) return
    const saved = saveDeviceLockKernel(storage, principal, id)
    if (!saved.saved) reportUiError("device.lock.kernel", saved.reason)
  }, [principal, storage])

  return { kernels, kernel, choose }
}

/** Watches `device.lock` on one kernel while `active` is true and exposes typed PIN/lock mutations. */
export function useDeviceLock(
  navigator: Navigator,
  kernelId: KernelId | null,
  active: boolean,
): DeviceLockController {
  const store = useDataStore()
  const view = useResource(deviceLockResource, kernelId, undefined)
  const [error, setError] = useState<string | null>(null)
  const latestResult = useRef<DeviceLockMutationResult>({ ok: false })
  const latestTalk = useRef<DeviceLockMutationResult>({ ok: false })
  const activeKernelRef = useRef<KernelId | null>(kernelId)
  activeKernelRef.current = kernelId

  useEffect(() => {
    if (!active || !kernelId) return
    setError(null)
    return navigator.watchKernelResource(
      kernelId,
      deviceLockResource,
      undefined,
      lockFeedParams,
      () => {},
    )
  }, [active, kernelId, navigator])

  const client = useMemo(() => {
    if (!kernelId) return null
    return startKernelDeviceLock(request => navigator.requestKernel(kernelId, request as unknown as Record<string, unknown>))
  }, [kernelId, navigator])

  const runMutation = useCallback(async (
    op: (api: NonNullable<typeof client>) => Promise<DeviceLockState>,
    keep = true,
  ): Promise<DeviceLockMutationResult> => {
    if (!client || !kernelId) {
      const refusal: DeviceLockRefusal = { code: "kernel_unavailable", message: "Connect to this device before changing lock settings." }
      return { ok: false, refusal }
    }
    try {
      const next = await op(client)
      setError(null)
      if (keep) store.put(deviceLockResource, kernelId, undefined, next)
      return { ok: true, state: next }
    } catch (err) {
      const refusal = deviceLockRefusal(err)
      return { ok: false, refusal }
    }
  }, [client, kernelId, store])

  const refreshAction = useAction("device.lock.refresh", async () => {
    if (!client || !kernelId) {
      setError("Connect to this device before changing lock settings.")
      return
    }
    const targetKernel = kernelId
    const before = store.view(deviceLockResource, targetKernel, undefined)
    try {
      const next = await client.status()
      if (activeKernelRef.current === targetKernel) setError(null)
      // Keep the polled answer only if no newer record arrived (e.g. from the live feed) while the read was in flight.
      if (store.view(deviceLockResource, targetKernel, undefined) === before) {
        store.put(deviceLockResource, targetKernel, undefined, next)
      }
    } catch (err) {
      const refusal = deviceLockRefusal(err)
      if (activeKernelRef.current === targetKernel && store.view(deviceLockResource, targetKernel, undefined).state !== "data") {
        setError(refusal.message)
      }
    }
  })
  const lockAction = useAction("device.lock.lock", async () => {
    latestResult.current = await runMutation(api => api.lock())
  })
  const unlockAction = useAction("device.lock.unlock", async (pin: string) => {
    latestResult.current = await runMutation(api => api.unlock(pin))
  })
  const talkAction = useAction("device.lock.talk", async (on: boolean) => {
    // The feed brings "Listening" within milliseconds. This answer was taken before that: kept, it would hide that the phone records.
    latestTalk.current = await runMutation(api => api.talk(on), false)
  })
  const talkWhileLockedAction = useAction("device.lock.talk_while_locked", async (on: boolean) => {
    latestResult.current = await runMutation(api => api.setTalkWhileLocked(on))
  })
  const heyPhoneWhileLockedAction = useAction("device.lock.hey_phone_while_locked", async (on: boolean) => {
    latestResult.current = await runMutation(api => api.setHeyPhoneWhileLocked(on))
  })
  const setPinAction = useAction("device.lock.set_pin", async (params: { readonly currentPin?: string; readonly newPin: string }) => {
    latestResult.current = await runMutation(api => api.setPin(params))
  })
  const clearPinAction = useAction("device.lock.clear_pin", async (currentPin: string) => {
    latestResult.current = await runMutation(api => api.clearPin(currentPin))
  })
  const autoLockAction = useAction("device.lock.auto_lock", async (seconds: number | null) => {
    latestResult.current = await runMutation(api => api.setAutoLock(seconds))
  })

  const state = view.state === "data" ? view.data : null
  useEffect(() => {
    if (state !== null) setError(null)
  }, [state])
  const loading = Boolean(active && kernelId && state === null && error === null)
  const busy = (state === null && refreshAction.busy) || lockAction.busy || unlockAction.busy || setPinAction.busy || clearPinAction.busy || autoLockAction.busy || talkWhileLockedAction.busy || heyPhoneWhileLockedAction.busy

  return {
    state,
    loading,
    busy,
    error,
    refresh: async () => { await refreshAction.run() },
    lock: async () => {
      latestResult.current = { ok: false }
      await lockAction.run()
      return latestResult.current
    },
    unlock: async pin => {
      latestResult.current = { ok: false }
      await unlockAction.run(pin)
      return latestResult.current
    },
    talk: async on => {
      latestTalk.current = { ok: false }
      await talkAction.run(on)
      return latestTalk.current
    },
    setTalkWhileLocked: async on => {
      latestResult.current = { ok: false }
      await talkWhileLockedAction.run(on)
      return latestResult.current
    },
    setHeyPhoneWhileLocked: async on => {
      latestResult.current = { ok: false }
      await heyPhoneWhileLockedAction.run(on)
      return latestResult.current
    },
    setPin: async params => {
      latestResult.current = { ok: false }
      await setPinAction.run(params)
      return latestResult.current
    },
    clearPin: async currentPin => {
      latestResult.current = { ok: false }
      await clearPinAction.run(currentPin)
      return latestResult.current
    },
    setAutoLock: async seconds => {
      latestResult.current = { ok: false }
      await autoLockAction.run(seconds)
      return latestResult.current
    },
  }
}

export interface LockEmergencyCallController {
  readonly activeCall: CallSnapshot | null
  readonly placing: boolean
  readonly hangingUp?: boolean
  readonly busy: boolean
  readonly error: string | null
  readonly muted: boolean
  readonly speaker: boolean
  readonly clearError: () => void
  readonly place: (number: string) => Promise<boolean>
  readonly hangup: () => Promise<boolean>
  readonly setAudioRoute: (muted: boolean, speaker: boolean) => Promise<void>
}

/** Data-layer controller for emergency calls initiated from the locked phone screen (row 1156).
 * Synchronizes tracked emergency call state with the live `calls` resource feed (`phoneStatusResource`)
 * so remote termination clears active-call controls, and only clears after a confirmed hangup.
 */
export function useLockEmergencyCall(
  navigator: Navigator,
  kernelId: KernelId,
): LockEmergencyCallController {
  const phoneStatus = useOptionalResource(phoneStatusResource, kernelId, undefined)
  const [placedCall, setPlacedCall] = useState<CallSnapshot | null>(null)
  const [seenOnFeed, setSeenOnFeed] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [muted, setMuted] = useState(false)
  const [speaker, setSpeaker] = useState(false)
  const lastPlaceOkRef = useRef(false)
  const lastHangupOkRef = useRef(false)
  const feedDataAtPlaceRef = useRef<unknown>(undefined)

  useEffect(() => {
    return navigator.watchKernelResource(kernelId, phoneStatusResource, undefined, {}, () => {})
  }, [kernelId, navigator])

  const feedData = phoneStatus && "data" in phoneStatus ? phoneStatus.data : null

  const liveOpenCall = useMemo(() => {
    if (!placedCall || !feedData) return null
    return feedData.open_calls.find(entry => entry.call_id === placedCall.call_id) ?? null
  }, [placedCall, feedData])

  useEffect(() => {
    if (!placedCall) return
    if (!feedData) return
    if (liveOpenCall) {
      if (!seenOnFeed) setSeenOnFeed(true)
      if (liveOpenCall.state === "ended") {
        setPlacedCall(null)
        setSeenOnFeed(false)
        setMuted(false)
        setSpeaker(false)
      }
      return
    }
    // Call is absent from open_calls: clear once we either saw it on the feed earlier or
    // received a fresh phoneStatus snapshot after placement.
    if (seenOnFeed || feedData !== feedDataAtPlaceRef.current) {
      setPlacedCall(null)
      setSeenOnFeed(false)
      setMuted(false)
      setSpeaker(false)
    }
  }, [placedCall, liveOpenCall, seenOnFeed, feedData])

  const activeCall = liveOpenCall ?? placedCall
  const activeCallId = activeCall?.call_id ?? null
  const activeCallIdRef = useRef<string | null>(activeCallId)
  activeCallIdRef.current = activeCallId
  const [audioPendingCallIds, setAudioPendingCallIds] = useState<readonly string[]>([])
  const effectiveMuted = liveOpenCall ? liveOpenCall.muted : muted
  const effectiveSpeaker = liveOpenCall ? liveOpenCall.speaker : speaker

  const client = useMemo(
    () => createKernelPhoneClient(kernelId, {
      send: <TResponse = Record<string, unknown>>(req: Record<string, unknown>) =>
        navigator.requestKernel(kernelId, req) as Promise<TResponse>,
    }),
    [kernelId, navigator],
  )

  const placeAction = useAction("device.lock.emergency.place", async (number: string) => {
    lastPlaceOkRef.current = false
    setError(null)
    try {
      const outcome = await client.place(number, { kind: "person" })
      feedDataAtPlaceRef.current = feedData
      setSeenOnFeed(false)
      setPlacedCall(outcome.detail.call)
      setMuted(outcome.detail.call.muted)
      setSpeaker(outcome.detail.call.speaker)
      lastPlaceOkRef.current = true
    } catch (err) {
      setError(deviceLockRefusal(err).message || "Only emergency numbers can be dialed while locked.")
    }
  })

  const hangupAction = useAction("device.lock.emergency.hangup", async (callId: string) => {
    lastHangupOkRef.current = false
    setError(null)
    try {
      await client.hangup(callId)
      setPlacedCall(null)
      setSeenOnFeed(false)
      setMuted(false)
      setSpeaker(false)
      lastHangupOkRef.current = true
    } catch (err) {
      setError(deviceLockRefusal(err).message || "Could not end the emergency call. Try again.")
    }
  })

  const audioAction = useKeyedAction(
    "device.lock.emergency.audio",
    (params: { readonly callId: string; readonly muted: boolean; readonly speaker: boolean }) => params.callId,
    async (params: { readonly callId: string; readonly muted: boolean; readonly speaker: boolean }) => {
      setAudioPendingCallIds(current => current.includes(params.callId) ? current : [...current, params.callId])
      setError(null)
      try {
        const updated = await client.setAudioRoute(params.callId, params.muted, params.speaker)
        if (activeCallIdRef.current !== params.callId) return
        setMuted(updated.detail.call.muted)
        setSpeaker(updated.detail.call.speaker)
      } catch (err) {
        if (activeCallIdRef.current !== params.callId) return
        setError(deviceLockRefusal(err).message || "Could not update call audio.")
      } finally {
        setAudioPendingCallIds(current => current.filter(id => id !== params.callId))
      }
    },
  )

  const audioBusy = activeCallId !== null && audioPendingCallIds.includes(activeCallId)

  return {
    activeCall,
    placing: placeAction.busy,
    hangingUp: hangupAction.busy,
    busy: placeAction.busy || hangupAction.busy || audioBusy,
    error,
    muted: effectiveMuted,
    speaker: effectiveSpeaker,
    clearError: useCallback(() => setError(null), []),
    place: async number => {
      await placeAction.run(number)
      return lastPlaceOkRef.current
    },
    hangup: async () => {
      if (!activeCall) return true
      await hangupAction.run(activeCall.call_id)
      return lastHangupOkRef.current
    },
    setAudioRoute: async (nextMuted, nextSpeaker) => {
      if (!activeCall) return
      await audioAction.run({ callId: activeCall.call_id, muted: nextMuted, speaker: nextSpeaker })
    },
  }
}

/** Reads whether the kernel has a recorded owner voice print for "Hey phone" while locked. */
export function useOwnerVoiceRecorded(navigator: Navigator, kernelId: KernelId | null): boolean {
  const [hasVoicePrint, setHasVoicePrint] = useState(false)
  useEffect(() => {
    if (!kernelId) {
      setHasVoicePrint(false)
      return
    }
    let cancelled = false
    void navigator.requestKernel(kernelId, { Voice: { command: { op: "status" } } })
      .then(reply => {
        if (cancelled) return
        const voice = (reply as { Voice?: { result?: { status?: { owner_voice?: { recorded_at_ms?: number | null } } } } })
          ?.Voice?.result?.status?.owner_voice
        setHasVoicePrint(typeof voice?.recorded_at_ms === "number")
      })
      .catch(() => {
        if (!cancelled) setHasVoicePrint(false)
      })
    return () => { cancelled = true }
  }, [navigator, kernelId])
  return hasVoicePrint
}
