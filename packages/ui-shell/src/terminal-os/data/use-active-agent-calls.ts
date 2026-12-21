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
  type CallSnapshot,
  type KernelId,
  type Navigator,
  type OutlineKernel,
  type PhoneStatus,
} from "@chariox/terminal-domain"
import { useOptionalDataStore, type ActionFailureNotifier } from "./data-context.js"
import type { InboxEntry } from "./use-person-inbox.js"
import { formatRollbackReason, useKeyedAction } from "./use-action.js"

export interface ActiveAgentCallEntry {
  readonly key: string
  readonly kernel: OutlineKernel
  readonly call: CallSnapshot
  /** Display name of the agent placing/handling the call. */
  readonly agentName: string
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

/** An active phone call whose audio is currently streamed to a remote client over the relay (Row 1052). */
export interface ActiveRemoteCallEntry {
  readonly key: string
  readonly kernel: OutlineKernel
  readonly call: CallSnapshot
  readonly streamId: string
}

/** An active phone call handled by the person on one of their phones (Row 1268). */
export interface ActivePersonCallEntry {
  readonly kernel: OutlineKernel
  readonly callId: string
  readonly call?: CallSnapshot
}

export function activeAgentCallEntries(
  kernels: readonly OutlineKernel[],
  statusByKernel: ReadonlyMap<KernelId, PhoneStatus>,
  cards: readonly InboxEntry[],
): readonly ActiveAgentCallEntry[] {
  const entries: ActiveAgentCallEntry[] = []
  const seenKernels = new Set<KernelId>()
  const seenCallIds = new Set<string>()
  for (const kernel of kernels) {
    if (kernel.shared || !kernel.availability.listed || seenKernels.has(kernel.id)) continue
    seenKernels.add(kernel.id)
    const status = statusByKernel.get(kernel.id)
    if (!status) continue
    for (const call of status.open_calls) {
      if (call.state === "ended" || call.state === "ringing_in") continue
      if (call.handler.kind !== "agent" && call.handler.kind !== "message_taker") continue
      if (seenCallIds.has(call.call_id)) continue
      seenCallIds.add(call.call_id)
      const handover = cards.find(entry =>
        entry.kernel.id === kernel.id && !entry.reconnecting && entry.card.kind === "needs_you" &&
        entry.card.interaction.cardType === "call_hand_over" && entry.card.interaction.id === `call-hand-over-${call.call_id}`,
      )
      entries.push({
        ...(handover ? { handover } : {}),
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
): readonly ActiveRemoteCallEntry[] {
  const entries: ActiveRemoteCallEntry[] = []
  const seenKernels = new Set<KernelId>()
  const seenCallIds = new Set<string>()
  for (const kernel of kernels) {
    if (kernel.shared || !kernel.availability.listed || seenKernels.has(kernel.id)) continue
    seenKernels.add(kernel.id)
    const status = statusByKernel.get(kernel.id)
    if (!status) continue
    for (const call of status.open_calls) {
      if (call.state !== "active" || call.audio_owner?.kind !== "remote") continue
      if (seenCallIds.has(call.call_id)) continue
      seenCallIds.add(call.call_id)
      entries.push({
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
): readonly ActivePersonCallEntry[] {
  const entries: ActivePersonCallEntry[] = []
  const seenKernels = new Set<KernelId>()
  const seenCallIds = new Set<string>()
  for (const kernel of kernels) {
    if (kernel.shared || !kernel.availability.listed || seenKernels.has(kernel.id)) continue
    seenKernels.add(kernel.id)
    const calls = statusByKernel.get(kernel.id)?.open_calls ?? []
    for (const call of calls) {
      if (
        (call.state !== "dialing" && call.state !== "ringing_out" && call.state !== "active")
        || call.handler.kind !== "person"
      ) continue
      if (seenCallIds.has(call.call_id)) continue
      seenCallIds.add(call.call_id)
      entries.push({ kernel, callId: call.call_id, call })
    }
  }
  return entries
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
  const [pending, setPending] = useState<ReadonlySet<string>>(() => new Set())
  const [actionErrors, setActionErrors] = useState<ReadonlyMap<string, string>>(() => new Map())
  const [audioErrors, setAudioErrors] = useState<ReadonlyMap<string, string>>(() => new Map())
  const ownListedIds = [...new Set(
    kernels.filter(kernel => !kernel.shared && kernel.availability.listed).map(kernel => kernel.id),
  )].join("\n")
  const connectedOwnIds = [...new Set(
    kernels
      .filter(kernel => !kernel.shared && kernel.connectivity.state === "connected")
      .map(kernel => kernel.id),
  )].join("\n")

  // Prune only genuinely removed/unlisted kernels; retain remembered PhoneStatus across transient reconnects.
  useEffect(() => {
    const listedSet = new Set<KernelId>(ownListedIds.split("\n").filter(Boolean) as KernelId[])
    setByKernel(previous => {
      let changed = false
      for (const existing of previous.keys()) {
        if (!listedSet.has(existing)) { changed = true; break }
      }
      if (!changed) return previous
      const next = new Map<KernelId, PhoneStatus>()
      for (const [k, v] of previous) if (listedSet.has(k)) next.set(k, v)
      return next
    })
  }, [ownListedIds])

  useEffect(() => {
    const ids = connectedOwnIds.split("\n").filter(Boolean) as KernelId[]
    const stops = ids.map(kernelId =>
      navigator.watchKernelResource(kernelId, phoneStatusResource, undefined, {}, status => {
        setByKernel(previous => {
          const next = new Map(previous)
          next.set(kernelId, status)
          return next
        })
      }),
    )
    return () => {
      for (const stop of stops) stop()
    }
  }, [navigator, connectedOwnIds])

  const baseEntries = useMemo(() => activeAgentCallEntries(kernels, byKernel, cards), [kernels, byKernel, cards])
  const activeEntryKeys = baseEntries.map(entry => entry.key).join("\n")
  useEffect(() => {
    const liveKeys = new Set(activeEntryKeys.split("\n").filter(Boolean))
    setActionErrors(current => pruneMapByKeys(current, liveKeys))
    setAudioErrors(current => pruneMapByKeys(current, liveKeys))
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
  const remoteCalls = useMemo(() => activeRemoteCallEntries(kernels, byKernel), [kernels, byKernel])
  const answered = useMemo(() => activePersonCallEntries(kernels, byKernel), [kernels, byKernel])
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

  const actOnCall = useKeyedAction<[ActiveAgentCallEntry, "hangup" | "take_over", ((call: CallSnapshot) => void)?]>(
    "phone.agent-call",
    (entry, _action, _onCall) => entry.key,
    async (entry, action, onCall) => {
      setPending(current => new Set(current).add(entry.key))
      setActionErrors(current => {
        if (!current.has(entry.key)) return current
        const next = new Map(current)
        next.delete(entry.key)
        return next
      })
      try {
        const request = action === "hangup" ? callHangupRequest(entry.call.call_id) : callTakeOverRequest(entry.call.call_id)
        const response = await navigator.requestKernel(entry.kernel.id, request)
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
        const message = formatRollbackReason(agentCallFailureFallback(action), error, { machineName: entry.kernel.name })
        setActionErrors(current => {
          const next = new Map(current)
          next.set(entry.key, message)
          return next
        })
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
      failureMessage: (_entry, action) => agentCallFailureFallback(action),
      failureDetails: entry => ({ machineName: entry.kernel.name }),
      ...(notify ? { notify } : {}),
    },
  )

  const setAudioRoute = useKeyedAction(
    "phone.agent-call.audio",
    (entry: ActiveAgentCallEntry, _muted: boolean, _speaker: boolean) => entry.key,
    async (entry: ActiveAgentCallEntry, muted: boolean, speaker: boolean) => {
      const pendingKey = agentCallAudioPendingKey(entry.key)
      setPending(current => new Set(current).add(pendingKey))
      setAudioErrors(current => {
        if (!current.has(entry.key)) return current
        const next = new Map(current)
        next.delete(entry.key)
        return next
      })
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
        setAudioErrors(current => {
          const next = new Map(current)
          next.set(entry.key, message)
          return next
        })
        throw error
      } finally {
        setPending(current => {
          const next = new Set(current)
          next.delete(pendingKey)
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

  return { entries, answered, remoteCalls, voiceCapable, nonVoice, pending, run: actOnCall.run, setAudioRoute: setAudioRoute.run, guide: guideCall.run }
}
