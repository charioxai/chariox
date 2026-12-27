// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Active agent calls across the person's own machines:
// No outgoing-call confirmation card — when an agent places a call, the kernel's live `calls` resource feed
// announces it on every device ("<agent> is calling <number>" with Hang up / Take over).
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import {
  callHangupRequest,
  callInstructRequest,
  callSetAudioRouteRequest,
  callTakeOverRequest,
  phoneStatusResource,
  readPhoneActionResponse,
  whenKernelReady,
  type CallSnapshot,
  type KernelId,
  type KernelRequest,
  type Navigator,
  type OutlineKernel,
  type PhoneStatus,
} from "@chariox/terminal-domain"
import { useOptionalDataStore, type ActionFailureNotifier } from "./data-context.js"
import { reconnectingKeepMs, type InboxEntry } from "./use-person-inbox.js"
import { formatRollbackReason, useKeyedAction } from "./use-action.js"

export { reconnectingKeepMs } from "./use-person-inbox.js"

export interface ActiveAgentCallEntry {
  readonly key: string
  readonly kernel: OutlineKernel
  readonly call: CallSnapshot
  /** Display name of the agent placing/handling the call. */
  readonly agentName: string
  /** The machine's connection dropped: the call stays visible briefly, with actions disabled until it reconnects. */
  readonly reconnecting?: boolean
  readonly handover?: InboxEntry
  readonly actionError?: string
  readonly audioError?: string
}

function pruneMapByKeys(current: ReadonlyMap<string, string>, liveKeys: ReadonlySet<string>): ReadonlyMap<string, string> {
  let changed = false
  for (const key of current.keys()) {
    if (!liveKeys.has(key)) { changed = true; break }
  }
  if (!changed) return current
  const next = new Map<string, string>()
  for (const [key, message] of current) if (liveKeys.has(key)) next.set(key, message)
  return next
}

function mergeCallSnapshot(status: PhoneStatus, updated: CallSnapshot): PhoneStatus | null {
  const existing = status.open_calls.find(call => call.call_id === updated.call_id)
  // Never resurrect a call that already ended or disappeared on the live `calls` feed while the RPC was in flight.
  if (updated.state !== "ended" && (!existing || existing.state === "ended")) return null
  const openCalls = updated.state === "ended"
    ? status.open_calls.filter(call => call.call_id !== updated.call_id)
    : status.open_calls.map(call => (call.call_id === updated.call_id ? updated : call))
  return { ...status, open_calls: openCalls }
}

const agentCallFailureFallback = (action: "hangup" | "take_over"): string =>
  action === "hangup" ? "Couldn’t hang up" : "Couldn’t take over the call"

/** Pending key used while switching mute/speaker on an agent call so Hang up remains actionable. */
export const agentCallAudioPendingKey = (entryKey: string): string => `${entryKey}\u0000audio`
export const agentCallAudioControlPendingKey = (entryKey: string, control: "mute" | "speaker"): string => `${entryKey}\u0000audio\u0000${control}`
/** Pending key set only while Hang up itself is in flight, so Take over or reconnect never spins Hang up. */
export const agentCallHangupPendingKey = (entryKey: string): string => `${entryKey}\u0000hangup`

/** How long a failed action/audio line on a running agent call stays before clearing (row 2241). */
export const agentCallErrorDismissMs = 5_000

/** An active phone call whose audio is currently streamed to a remote client over the relay (Row 1052). */
export interface ActiveRemoteCallEntry {
  readonly key: string
  readonly kernel: OutlineKernel
  readonly call: CallSnapshot
  readonly streamId: string
  readonly reconnecting?: boolean
}

/** An active phone call handled by the person on one of their phones (Row 1268). */
export interface ActivePersonCallEntry {
  readonly kernel: OutlineKernel
  readonly callId: string
  readonly call?: CallSnapshot
  readonly reconnecting?: boolean
}

const hasRememberedCall = (status: PhoneStatus | undefined): boolean =>
  Boolean(status?.open_calls.some(call =>
    (call.state !== "ended" && call.state !== "ringing_in" && (call.handler.kind === "agent" || call.handler.kind === "message_taker"))
    || (call.state === "active" && (call.handler.kind === "person" || call.audio_owner?.kind === "remote")),
  ))

function kernelCallSince(
  kernel: OutlineKernel,
  fallbackSince?: ReadonlyMap<KernelId, number>,
): number | undefined {
  if (kernel.connectivity.state === "reconnecting" && kernel.connectivity.since !== undefined) {
    return kernel.connectivity.since
  }
  return fallbackSince?.get(kernel.id)
}

function kernelCallConnectivity(
  kernel: OutlineKernel,
  now: number,
  fallbackSince?: ReadonlyMap<KernelId, number>,
): { readonly expired: boolean; readonly reconnecting: boolean } {
  if (kernel.connectivity.state === "connected") return { expired: false, reconnecting: false }
  const since = kernelCallSince(kernel, fallbackSince)
  const expired = since !== undefined && now - since > reconnectingKeepMs
  return { expired, reconnecting: !expired }
}

export function activeAgentCallEntries(
  kernels: readonly OutlineKernel[],
  statusByKernel: ReadonlyMap<KernelId, PhoneStatus>,
  cards: readonly InboxEntry[],
  now = Date.now(),
  fallbackSince?: ReadonlyMap<KernelId, number>,
): readonly ActiveAgentCallEntry[] {
  const entries: ActiveAgentCallEntry[] = []
  const seenKernels = new Set<KernelId>()
  const seenCallIds = new Set<string>()
  for (const kernel of kernels) {
    if (kernel.shared || !kernel.availability.listed || seenKernels.has(kernel.id)) continue
    seenKernels.add(kernel.id)
    const { expired, reconnecting } = kernelCallConnectivity(kernel, now, fallbackSince)
    if (expired) continue
    const status = statusByKernel.get(kernel.id)
    if (!status) continue
    for (const call of status.open_calls) {
      if (call.state === "ended" || call.state === "ringing_in") continue
      if (call.handler.kind !== "agent" && call.handler.kind !== "message_taker") continue
      if (seenCallIds.has(call.call_id)) continue
      seenCallIds.add(call.call_id)
      const handover = reconnecting ? undefined : cards.find(entry =>
        entry.kernel.id === kernel.id && !entry.reconnecting && entry.card.kind === "needs_you" &&
        entry.card.interaction.cardType === "call_hand_over" && entry.card.interaction.id === `call-hand-over-${call.call_id}`,
      )
      entries.push({
        ...(handover ? { handover } : {}),
        ...(reconnecting ? { reconnecting: true } : {}),
        key: `${kernel.id}\u0000call\u0000${call.call_id}`,
        kernel,
        call,
        agentName: status.call_agent?.name?.trim() || "Call agent",
      })
    }
  }
  return entries
}

export function activeRemoteCallEntries(
  kernels: readonly OutlineKernel[],
  statusByKernel: ReadonlyMap<KernelId, PhoneStatus>,
  now = Date.now(),
  fallbackSince?: ReadonlyMap<KernelId, number>,
): readonly ActiveRemoteCallEntry[] {
  const entries: ActiveRemoteCallEntry[] = []
  const seenKernels = new Set<KernelId>()
  const seenCallIds = new Set<string>()
  for (const kernel of kernels) {
    if (kernel.shared || !kernel.availability.listed || seenKernels.has(kernel.id)) continue
    seenKernels.add(kernel.id)
    const { expired, reconnecting } = kernelCallConnectivity(kernel, now, fallbackSince)
    if (expired) continue
    const status = statusByKernel.get(kernel.id)
    if (!status) continue
    for (const call of status.open_calls) {
      if (call.state !== "active" || call.audio_owner?.kind !== "remote") continue
      if (seenCallIds.has(call.call_id)) continue
      seenCallIds.add(call.call_id)
      entries.push({
        ...(reconnecting ? { reconnecting: true } : {}),
        key: `${kernel.id}\u0000remote\u0000${call.call_id}`,
        kernel,
        call,
        streamId: call.audio_owner.stream_id,
      })
    }
  }
  return entries
}

export function activePersonCallEntries(
  kernels: readonly OutlineKernel[],
  statusByKernel: ReadonlyMap<KernelId, PhoneStatus>,
  now = Date.now(),
  fallbackSince?: ReadonlyMap<KernelId, number>,
): readonly ActivePersonCallEntry[] {
  const entries: ActivePersonCallEntry[] = []
  const seenKernels = new Set<KernelId>()
  const seenCallIds = new Set<string>()
  for (const kernel of kernels) {
    if (kernel.shared || !kernel.availability.listed || seenKernels.has(kernel.id)) continue
    seenKernels.add(kernel.id)
    const { expired, reconnecting } = kernelCallConnectivity(kernel, now, fallbackSince)
    if (expired) continue
    const calls = statusByKernel.get(kernel.id)?.open_calls ?? []
    for (const call of calls) {
      if (
        (call.state !== "dialing" && call.state !== "ringing_out" && call.state !== "active")
        || call.handler.kind !== "person"
      ) continue
      if (seenCallIds.has(call.call_id)) continue
      seenCallIds.add(call.call_id)
      entries.push({
        ...(reconnecting ? { reconnecting: true } : {}),
        kernel,
        callId: call.call_id,
        call,
      })
    }
  }
  return entries
}

export function useRemoteCallHangup() {
  return useKeyedAction<[ActiveRemoteCallEntry, Navigator["requestKernel"]]>(
    "phone.remote-call.hangup",
    entry => entry.key,
    async (entry, requestKernel) => {
      const response = await requestKernel(entry.kernel.id, callHangupRequest(entry.call.call_id))
      if (!response || typeof response !== "object" || !("Call" in response)) {
        throw new Error("The machine did not confirm the call action.")
      }
    },
    {
      failureMessage: agentCallFailureFallback("hangup"),
      failureDetails: entry => ({ machineName: entry.kernel.name }),
    },
  )
}

// After a reconnect only a fresh status can confirm the original call. Retry the read, never the hangup.
export async function remoteCallStillOpen(
  entry: ActiveRemoteCallEntry,
  kernels: Navigator["kernels"],
  requestKernel: Navigator["requestKernel"],
  cancelled: () => boolean,
): Promise<boolean> {
  const kernelId = entry.kernel.id
  const statusRequest: KernelRequest = { Call: { command: { op: "status" } } }
  for (let attempt = 0; attempt < 12; attempt++) {
    await whenKernelReady(kernels, kernelId)
    if (cancelled()) return false
    try {
      const response = await requestKernel(kernelId, statusRequest)
      if (cancelled() || !response || typeof response !== "object" || !("Call" in response)) return false
      const fresh = phoneStatusResource.sanitize(response.Call)
      return fresh?.open_calls.some(call => call.call_id === entry.call.call_id && call.state !== "ended") ?? false
    } catch {
      if (attempt < 11) await new Promise(resolve => setTimeout(resolve, 300))
    }
  }
  return false
}

export function useActiveAgentCalls(
  navigator: Navigator,
  kernels: readonly OutlineKernel[],
  cards: readonly InboxEntry[],
  notify?: ActionFailureNotifier,
) {
  const dataStore = useOptionalDataStore() ?? navigator.data
  const [byKernel, setByKernel] = useState<ReadonlyMap<KernelId, PhoneStatus>>(new Map())
  const byKernelRef = useRef(byKernel)
  byKernelRef.current = byKernel
  const [disconnectedSince, setDisconnectedSince] = useState<ReadonlyMap<KernelId, number>>(new Map())
  const [now, setNow] = useState(() => Date.now())
  const [pending, setPending] = useState<ReadonlySet<string>>(() => new Set())
  const pendingRef = useRef(pending)
  pendingRef.current = pending
  const queuedHangupsRef = useRef<Map<string, {
    readonly entry: ActiveAgentCallEntry
    readonly kernelId: KernelId
    readonly callId: string
    readonly onCall?: ((call: CallSnapshot) => void) | undefined
  }>>(new Map())
  const kernelsRef = useRef(kernels)
  kernelsRef.current = kernels
  const [actionErrors, setActionErrors] = useState<ReadonlyMap<string, string>>(() => new Map())
  const [audioErrors, setAudioErrors] = useState<ReadonlyMap<string, string>>(() => new Map())
  const actionErrorTimersRef = useRef(new Map<string, ReturnType<typeof setTimeout>>())
  const audioErrorTimersRef = useRef(new Map<string, ReturnType<typeof setTimeout>>())
  useEffect(() => () => {
    for (const timer of actionErrorTimersRef.current.values()) clearTimeout(timer)
    for (const timer of audioErrorTimersRef.current.values()) clearTimeout(timer)
    actionErrorTimersRef.current.clear()
    audioErrorTimersRef.current.clear()
  }, [])
  const clearTimedError = useCallback((
    timers: Map<string, ReturnType<typeof setTimeout>>,
    setter: typeof setActionErrors,
    key: string,
  ) => {
    const existing = timers.get(key)
    if (existing !== undefined) {
      clearTimeout(existing)
      timers.delete(key)
    }
    setter(current => {
      if (!current.has(key)) return current
      const next = new Map(current)
      next.delete(key)
      return next
    })
  }, [])
  const setTimedError = useCallback((
    timers: Map<string, ReturnType<typeof setTimeout>>,
    setter: typeof setActionErrors,
    key: string,
    message: string,
  ) => {
    const existing = timers.get(key)
    if (existing !== undefined) clearTimeout(existing)
    setter(current => {
      const next = new Map(current)
      next.set(key, message)
      return next
    })
    // `calls_audio_not_restored` can mean the other side cannot hear the person, so keep it visible.
    if (/could not restore the previous audio settings/i.test(message)) {
      timers.delete(key)
      return
    }
    const timer = setTimeout(() => {
      timers.delete(key)
      setter(current => {
        if (!current.has(key)) return current
        const next = new Map(current)
        next.delete(key)
        return next
      })
    }, agentCallErrorDismissMs)
    timers.set(key, timer)
  }, [])
  const ownListedIds = [...new Set(
    kernels.filter(kernel => !kernel.shared && kernel.availability.listed).map(kernel => kernel.id),
  )].join("\n")
  const connectedOwnIds = [...new Set(
    kernels
      .filter(kernel => !kernel.shared && kernel.connectivity.state === "connected")
      .map(kernel => kernel.id),
  )].join("\n")

  // Track disconnect start for listed kernels with remembered calls so permanently unreachable phones expire after reconnectingKeepMs.
  useEffect(() => {
    const listedById = new Map<KernelId, OutlineKernel>()
    for (const kernel of kernels) {
      if (!kernel.shared && kernel.availability.listed && !listedById.has(kernel.id)) {
        listedById.set(kernel.id, kernel)
      }
    }
    const currentNow = Date.now()
    const expiredIds = new Set<KernelId>()
    for (const [kernelId, status] of byKernel) {
      const kernel = listedById.get(kernelId)
      if (!kernel) {
        expiredIds.add(kernelId)
        continue
      }
      if (kernel.connectivity.state === "connected") continue
      if (!hasRememberedCall(status)) continue
      const since = kernelCallSince(kernel, disconnectedSince)
      if (since !== undefined && currentNow - since > reconnectingKeepMs) {
        expiredIds.add(kernelId)
      }
    }

    setDisconnectedSince(previous => {
      let changed = false
      const next = new Map<KernelId, number>()
      for (const [kernelId, kernel] of listedById) {
        if (expiredIds.has(kernelId) || kernel.connectivity.state === "connected") continue
        if (!hasRememberedCall(byKernel.get(kernelId))) continue
        const recorded = kernel.connectivity.state === "reconnecting" && kernel.connectivity.since !== undefined
          ? kernel.connectivity.since
          : previous.get(kernelId) ?? currentNow
        next.set(kernelId, recorded)
        if (previous.get(kernelId) !== recorded) changed = true
      }
      if (!changed && next.size === previous.size) return previous
      return next
    })

    if (expiredIds.size > 0) {
      setByKernel(previous => {
        let changed = false
        for (const kernelId of expiredIds) {
          if (previous.has(kernelId)) { changed = true; break }
        }
        if (!changed) return previous
        const next = new Map<KernelId, PhoneStatus>()
        for (const [k, v] of previous) if (!expiredIds.has(k)) next.set(k, v)
        return next
      })
    }
  }, [kernels, ownListedIds, byKernel, disconnectedSince, now])

  // Arm one timer for the earliest upcoming unreachable-call expiry; no periodic polling when idle or connected.
  let nextExpiry = Number.POSITIVE_INFINITY
  for (const kernel of kernels) {
    if (kernel.shared || !kernel.availability.listed || kernel.connectivity.state === "connected") continue
    if (!hasRememberedCall(byKernel.get(kernel.id))) continue
    const since = kernelCallSince(kernel, disconnectedSince)
    if (since === undefined) continue
    const deadline = since + reconnectingKeepMs + 1
    if (deadline < nextExpiry) nextExpiry = deadline
  }
  useEffect(() => {
    if (!Number.isFinite(nextExpiry)) return
    const currentNow = Date.now()
    const remaining = nextExpiry - currentNow
    if (remaining <= 0) {
      if (now < nextExpiry) setNow(currentNow)
      return
    }
    const timer = setTimeout(() => setNow(Date.now()), remaining + 10)
    return () => clearTimeout(timer)
  }, [nextExpiry, now])

  const flushQueuedHangupRef = useRef<(kernelId: KernelId, status: PhoneStatus) => void>(() => {})

  useEffect(() => {
    let active = true
    const ids = connectedOwnIds.split("\n").filter(Boolean) as KernelId[]
    const stops = ids.map(kernelId => {
      // Synchronous cache hydration during watchKernelResource replays pre-disconnect PhoneStatus;
      // never flush offline-queued hangups until fresh post-reconnect status arrives from the kernel.
      let hydrating = true
      const stop = navigator.watchKernelResource(kernelId, phoneStatusResource, undefined, {}, status => {
        setByKernel(previous => {
          const next = new Map(previous)
          next.set(kernelId, status)
          return next
        })
        if (!hydrating) flushQueuedHangupRef.current(kernelId, status)
      })
      hydrating = false
      let hasQueued = false
      for (const queued of queuedHangupsRef.current.values()) {
        if (queued.kernelId === kernelId) { hasQueued = true; break }
      }
      if (hasQueued) {
        const statusReq: KernelRequest = { Call: { command: { op: "status" } } }
        void (async () => {
          for (let attempt = 0; attempt < 12 && active; attempt++) {
            let stillQueued = false
            for (const queued of queuedHangupsRef.current.values()) {
              if (queued.kernelId === kernelId) { stillQueued = true; break }
            }
            if (!stillQueued) return
            try {
              const response = await navigator.requestKernel(kernelId, statusReq)
              if (!active || !response || typeof response !== "object" || !("Call" in response)) return
              const fresh = phoneStatusResource.sanitize((response as { readonly Call: unknown }).Call)
              if (fresh) {
                flushQueuedHangupRef.current(kernelId, fresh)
                return
              }
              return
            } catch {
              if (attempt < 11) await new Promise(resolve => setTimeout(resolve, 300))
            }
          }
        })()
      }
      return stop
    })
    return () => {
      active = false
      for (const stop of stops) stop()
    }
  }, [navigator, connectedOwnIds])

  const baseEntries = useMemo(
    () => activeAgentCallEntries(kernels, byKernel, cards, now, disconnectedSince),
    [kernels, byKernel, cards, now, disconnectedSince],
  )
  const activeEntryKeys = baseEntries.map(entry => entry.key).join("\n")
  useEffect(() => {
    const liveKeys = new Set(activeEntryKeys.split("\n").filter(Boolean))
    setActionErrors(current => pruneMapByKeys(current, liveKeys))
    setAudioErrors(current => pruneMapByKeys(current, liveKeys))
    // If a disconnected call expires from the screen before reconnect, drop any queued hangup for it.
    const expiredHangupKeys: string[] = []
    for (const [entryKey, queued] of queuedHangupsRef.current) {
      if (liveKeys.has(entryKey)) continue
      const kernel = kernelsRef.current.find(k => k.id === queued.kernelId)
      if (!kernel || kernel.connectivity.state !== "connected") {
        queuedHangupsRef.current.delete(entryKey)
        expiredHangupKeys.push(agentCallHangupPendingKey(entryKey))
      }
    }
    if (expiredHangupKeys.length > 0) {
      setPending(current => {
        const next = new Set(current)
        for (const key of expiredHangupKeys) next.delete(key)
        return next
      })
    }
  }, [activeEntryKeys])
  const entries = useMemo(() => {
    if (actionErrors.size === 0 && audioErrors.size === 0) return baseEntries
    return baseEntries.map(entry => {
      const actionError = actionErrors.get(entry.key)
      const audioError = audioErrors.get(entry.key)
      if (!actionError && !audioError) return entry
      return { ...entry, ...(actionError ? { actionError } : {}), ...(audioError ? { audioError } : {}) }
    })
  }, [baseEntries, actionErrors, audioErrors])
  const remoteCalls = useMemo(
    () => activeRemoteCallEntries(kernels, byKernel, now, disconnectedSince),
    [kernels, byKernel, now, disconnectedSince],
  )
  const answered = useMemo(
    () => activePersonCallEntries(kernels, byKernel, now, disconnectedSince),
    [kernels, byKernel, now, disconnectedSince],
  )
  const voiceCapable = useMemo(() => {
    const ids = new Set<KernelId>()
    for (const [kernelId, status] of byKernel) if (status.voice_capable) ids.add(kernelId)
    return ids as ReadonlySet<KernelId>
  }, [byKernel])
  const nonVoice = useMemo(() => {
    const ids = new Set<KernelId>()
    for (const [kernelId, status] of byKernel) if (!status.voice_capable) ids.add(kernelId)
    return ids as ReadonlySet<KernelId>
  }, [byKernel])

  const applyCallSnapshot = useCallback((kernelId: KernelId, updated: CallSnapshot) => {
    const current = byKernelRef.current.get(kernelId)
    const fallbackStoreView = !current ? dataStore?.view(phoneStatusResource, kernelId, undefined) : undefined
    const base = current ?? (fallbackStoreView?.state === "data" ? fallbackStoreView.data : undefined)
    const mergedForStore = base ? mergeCallSnapshot(base, updated) : null
    if (mergedForStore) dataStore?.put(phoneStatusResource, kernelId, undefined, mergedForStore)
    setByKernel(previous => {
      const status = previous.get(kernelId)
      if (!status) return previous
      const merged = mergeCallSnapshot(status, updated)
      if (!merged) return previous
      const next = new Map(previous)
      next.set(kernelId, merged)
      return next
    })
  }, [dataStore])

  const takeOverCall = useKeyedAction<[ActiveAgentCallEntry, ((call: CallSnapshot) => void)?]>(
    "phone.agent-call",
    (entry, _onCall) => entry.key,
    async (entry, onCall) => {
      setPending(current => new Set(current).add(entry.key))
      clearTimedError(actionErrorTimersRef.current, setActionErrors, entry.key)
      try {
        const response = await navigator.requestKernel(entry.kernel.id, callTakeOverRequest(entry.call.call_id))
        if (!response || typeof response !== "object" || !("Call" in response)) {
          throw new Error("The machine did not confirm the call action.")
        }
        try {
          const updated = readPhoneActionResponse(response).detail.call
          applyCallSnapshot(entry.kernel.id, updated)
          onCall?.(updated)
        } catch {
          // Live `calls` feed will still deliver the updated snapshot.
        }
      } catch (error) {
        const message = formatRollbackReason(agentCallFailureFallback("take_over"), error, { machineName: entry.kernel.name })
        setTimedError(actionErrorTimersRef.current, setActionErrors, entry.key, message)
        throw error
      } finally {
        setPending(current => {
          const next = new Set(current)
          next.delete(entry.key)
          return next
        })
      }
    },
    {
      failureMessage: () => agentCallFailureFallback("take_over"),
      failureDetails: entry => ({ machineName: entry.kernel.name }),
      ...(notify ? { notify } : {}),
    },
  )

  const hangupCall = useKeyedAction<[ActiveAgentCallEntry, ((call: CallSnapshot) => void)?]>(
    "phone.agent-call.hangup",
    (entry, _onCall) => entry.key,
    async (entry, onCall) => {
      const hangupKey = agentCallHangupPendingKey(entry.key)
      setPending(current => new Set(current).add(hangupKey))
      clearTimedError(actionErrorTimersRef.current, setActionErrors, entry.key)
      try {
        const response = await navigator.requestKernel(entry.kernel.id, callHangupRequest(entry.call.call_id))
        if (!response || typeof response !== "object" || !("Call" in response)) {
          throw new Error("The machine did not confirm the call action.")
        }
        try {
          const updated = readPhoneActionResponse(response).detail.call
          applyCallSnapshot(entry.kernel.id, updated)
          onCall?.(updated)
        } catch {
          // Live `calls` feed will still deliver the updated snapshot.
        }
      } catch (error) {
        const message = formatRollbackReason(agentCallFailureFallback("hangup"), error, { machineName: entry.kernel.name })
        setTimedError(actionErrorTimersRef.current, setActionErrors, entry.key, message)
        throw error
      } finally {
        setPending(current => {
          const next = new Set(current)
          next.delete(hangupKey)
          return next
        })
      }
    },
    {
      failureMessage: () => agentCallFailureFallback("hangup"),
      failureDetails: entry => ({ machineName: entry.kernel.name }),
      ...(notify ? { notify } : {}),
    },
  )

  flushQueuedHangupRef.current = (kernelId, status) => {
    const ready: Array<{
      readonly entryKey: string
      readonly queued: {
        readonly entry: ActiveAgentCallEntry
        readonly kernelId: KernelId
        readonly callId: string
        readonly onCall?: ((call: CallSnapshot) => void) | undefined
      }
    }> = []
    for (const [entryKey, queued] of queuedHangupsRef.current) {
      if (queued.kernelId === kernelId) ready.push({ entryKey, queued })
    }
    if (ready.length === 0) return
    const droppedKeys: string[] = []
    for (const { entryKey, queued } of ready) {
      queuedHangupsRef.current.delete(entryKey)
      const liveCall = status.open_calls.find(call => call.call_id === queued.callId && call.state !== "ended")
      if (liveCall) {
        void hangupCall.run({ ...queued.entry, call: liveCall, reconnecting: false }, queued.onCall)
      } else {
        droppedKeys.push(agentCallHangupPendingKey(entryKey))
      }
    }
    if (droppedKeys.length > 0) {
      setPending(current => {
        const next = new Set(current)
        for (const key of droppedKeys) next.delete(key)
        return next
      })
    }
  }

  const runCallAction = useCallback(
    (entry: ActiveAgentCallEntry, action: "hangup" | "take_over", onCall?: (call: CallSnapshot) => void): Promise<boolean> => {
      if (action === "take_over") return takeOverCall.run(entry, onCall)
      const hangupKey = agentCallHangupPendingKey(entry.key)
      if (pendingRef.current.has(hangupKey) || queuedHangupsRef.current.has(entry.key)) {
        return Promise.resolve(false)
      }
      const liveKernel = kernelsRef.current.find(k => k.id === entry.kernel.id)
      const disconnected = entry.reconnecting === true || (liveKernel !== undefined && liveKernel.connectivity.state !== "connected")
      if (disconnected) {
        queuedHangupsRef.current.set(entry.key, {
          entry,
          kernelId: entry.kernel.id,
          callId: entry.call.call_id,
          onCall,
        })
        setPending(current => new Set(current).add(hangupKey))
        return Promise.resolve(true)
      }
      return hangupCall.run(entry, onCall)
    },
    [takeOverCall, hangupCall],
  )

  const setAudioRoute = useKeyedAction(
    "phone.agent-call.audio",
    (entry: ActiveAgentCallEntry, _muted: boolean, _speaker: boolean) => entry.key,
    async (entry: ActiveAgentCallEntry, muted: boolean, speaker: boolean) => {
      const pendingKey = agentCallAudioPendingKey(entry.key)
      const controlKey = agentCallAudioControlPendingKey(entry.key, muted !== entry.call.muted ? "mute" : "speaker")
      setPending(current => {
        const next = new Set(current)
        next.add(pendingKey)
        next.add(controlKey)
        return next
      })
      clearTimedError(audioErrorTimersRef.current, setAudioErrors, entry.key)
      try {
        const response = await navigator.requestKernel(
          entry.kernel.id,
          callSetAudioRouteRequest(entry.call.call_id, muted, speaker),
        )
        if (!response || typeof response !== "object" || !("Call" in response)) {
          throw new Error("The machine did not confirm the audio change.")
        }
        try {
          const updated = readPhoneActionResponse(response).detail.call
          applyCallSnapshot(entry.kernel.id, updated)
        } catch {
          // Live `calls` feed will still deliver the updated snapshot.
        }
      } catch (error) {
        const message = formatRollbackReason("Couldn’t change call audio", error, { machineName: entry.kernel.name })
        setTimedError(audioErrorTimersRef.current, setAudioErrors, entry.key, message)
        throw error
      } finally {
        setPending(current => {
          const next = new Set(current)
          next.delete(pendingKey)
          next.delete(controlKey)
          return next
        })
      }
    },
  )

  const guideCall = useKeyedAction(
    "phone.agent-call.guide",
    (kernelId: KernelId, callId: string, _text: string) => `${kernelId}\u0000guide\u0000${callId}`,
    async (kernelId: KernelId, callId: string, text: string) => {
      const trimmed = text.trim()
      if (!trimmed) return
      const response = await navigator.requestKernel(kernelId, callInstructRequest(callId, trimmed))
      if (!response || typeof response !== "object" || !("Call" in response)) {
        throw new Error("The machine did not confirm the call guidance.")
      }
    },
  )

  return { entries, answered, remoteCalls, voiceCapable, nonVoice, pending, run: runCallAction, setAudioRoute: setAudioRoute.run, guide: guideCall.run }
}
