// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Data-layer hooks for the built-in Phone window (row 1038): opens a view link on the selected
// kernel, establishes the owner's kernel event subscription (`watchRoomList`), and reads and updates
// memory-only `phoneStatusResource` and `phoneHistoryResource` through the client DataStore.
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import {
  phoneHistoryResource,
  phoneStatusResource,
  whenKernelReady,
  type CallSnapshot,
  type CallTranscriptLine,
  type KernelId,
  type KernelPhoneClient,
  type KernelRequest,
  type KernelsState,
  type Navigator,
  type OutlineKernel,
  type PhoneActionOutcome,
  type PhoneStatus,
  type Store,
} from "@chariox/terminal-domain"
import { createKernelPhoneClient } from "@chariox/terminal-domain/phone"
import { reportBackgroundReadError } from "../ui-error.js"
import { useOptionalDataStore } from "./data-context.js"
import { isBrowserFetchError } from "./use-action.js"
import { useCallTranscript } from "./use-call-transcript.js"
import { useOptionalResource } from "./use-resource.js"

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

export function usePhoneClient(
  navigator: Pick<Navigator, "openViewLink"> | undefined,
  initial: KernelId | null,
  kernels: readonly OutlineKernel[],
  injected?: KernelPhoneClient,
): KernelPhoneClient | null {
  const target = useMemo(() => {
    const preferred = initial ? kernels.find(k => k.id === initial) : undefined
    return preferred ?? kernels.find(k => k.connectivity.state === "connected") ?? kernels[0] ?? null
  }, [initial, kernels])

  const connectedId = target && target.connectivity.state === "connected" ? target.id : null
  return useMachinePhoneClient(navigator?.openViewLink, connectedId, injected)
}

export function useMachinePhoneClient(
  openViewLink: Navigator["openViewLink"] | undefined,
  connectedId: KernelId | null,
  injected?: KernelPhoneClient,
): KernelPhoneClient | null {
  const [managed, setManaged] = useState<KernelPhoneClient | null>(null)

  useEffect(() => {
    if (injected || !openViewLink || !connectedId) {
      setManaged(null)
      return
    }
    const link = openViewLink(connectedId)
    setManaged(createKernelPhoneClient(connectedId, link))
    return () => {
      void link.close()
    }
  }, [injected, openViewLink, connectedId])

  return injected ?? (managed?.kernelId === connectedId ? managed : null)
}

/**
 * The other connected machines whose kernel reports a voice-capable modem, asked once while
 * `enabled` (Phone on a machine without one offers them as the next step). Each probe link closes
 * after its answer; a machine that does not answer is left out.
 */
export function useOtherCallingMachines(
  openViewLink: Navigator["openViewLink"] | undefined,
  kernels: readonly OutlineKernel[],
  currentId: KernelId | null,
  enabled: boolean,
): { readonly machines: readonly OutlineKernel[]; readonly settled: boolean } {
  const candidates = useMemo(
    () => kernels.filter(kernel => kernel.id !== currentId && kernel.connectivity.state === "connected" && kernel.availability?.listed !== false),
    [kernels, currentId],
  )
  const key = candidates.map(kernel => kernel.id).join("\n")
  const [answer, setAnswer] = useState<{ readonly key: string; readonly ids: readonly KernelId[] } | null>(null)

  useEffect(() => {
    if (!enabled || !openViewLink || candidates.length === 0) return
    let live = true
    void Promise.all(candidates.map(async kernel => {
      const link = openViewLink(kernel.id)
      try {
        return (await createKernelPhoneClient(kernel.id, link).status()).voice_capable ? kernel.id : null
      } catch {
        return null
      } finally {
        void link.close()
      }
    })).then(ids => {
      if (live) setAnswer({ key, ids: ids.filter((id): id is KernelId => id !== null) })
    })
    return () => { live = false }
    // `key` names exactly the candidates asked.
  }, [enabled, openViewLink, key])

  if (!enabled || !openViewLink || candidates.length === 0) return { machines: [], settled: true }
  if (answer?.key !== key) return { machines: [], settled: false }
  return { machines: candidates.filter(kernel => answer.ids.includes(kernel.id)), settled: true }
}

export interface PhoneDataState {
  readonly client: KernelPhoneClient | null
  readonly status: PhoneStatus | null
  readonly statusLoaded: boolean
  readonly activeCall: CallSnapshot | null
  readonly transcript: readonly CallTranscriptLine[]
  readonly history: readonly CallSnapshot[]
  readonly historyLoaded: boolean
  readonly historyFailed: boolean
  readonly readError: string | null
  readonly applyOutcome: (outcome: PhoneActionOutcome) => string | null
  /** Takes a deleted call out of the shown list at once. */
  readonly forgetCall: (callId: string) => void
  /** Reads the phone's status again from the kernel (after a call moved on); resolves once it is shown. */
  readonly resync: () => Promise<void>
  /** Reads status once to show the true call state after a refusal without incrementing `syncCount`. */
  readonly refreshStatusOnly: () => Promise<PhoneStatus | null>
  readonly clearReadError: () => void
  /** Counts the status reads that succeeded, so a view can drop a failure the fresh status replaced. */
  readonly syncCount: number
}

/** The call the Phone window shows: the first open call of the kernel's status. */
function openCallOf(status: PhoneStatus): CallSnapshot | null {
  return status.open_calls.find(call => call.state !== "ended") ?? null
}

export function usePhoneData(
  navigator: Pick<Navigator, "openViewLink"> | undefined,
  initial: KernelId | null,
  kernels: readonly OutlineKernel[],
  injected?: KernelPhoneClient,
  liveCallId?: string,
): PhoneDataState {
  const client = usePhoneClient(navigator, initial, kernels, injected)
  const store = useOptionalDataStore()
  const kernelId = client?.kernelId ?? null
  const statusView = useOptionalResource(phoneStatusResource, kernelId, undefined)
  const historyView = useOptionalResource(phoneHistoryResource, kernelId, undefined)

  const [localStatus, setLocalStatus] = useState<PhoneStatus | null>(null)
  const [statusLoaded, setStatusLoaded] = useState(false)
  const [localActiveCall, setActiveCall] = useState<CallSnapshot | null>(null)
  const [syncCount, setSyncCount] = useState(0)
  const [localHistory, setLocalHistory] = useState<readonly CallSnapshot[]>([])
  const [historyLoadedFor, setHistoryLoadedFor] = useState<KernelId | null>(null)
  const [historyFailedFor, setHistoryFailedFor] = useState<KernelId | null>(null)
  const [readError, setReadError] = useState<string | null>(null)

  const status = statusView.state === "data" ? statusView.data : localStatus
  const history = historyView.state === "data" ? historyView.data : localHistory
  const historyLoaded = historyView.state === "data" || (kernelId !== null && historyLoadedFor === kernelId)
  const historyFailed = !historyLoaded && kernelId !== null && historyFailedFor === kernelId
  const activeClientRef = useRef<KernelPhoneClient | null>(client)
  activeClientRef.current = client
  const refreshSeqRef = useRef(0)
  const historyLoadedRef = useRef(historyLoaded)
  historyLoadedRef.current = historyLoaded
  // The kernel's status is the authority for the open call: the shell's calls feed keeps it live in the store (the kernel
  // announces call changes there, not as events), so an answer from the ringing card or an end shows here without a request.
  const activeCall = liveCallId
    ? status?.open_calls.find(
      call => call.call_id === liveCallId
        && (call.state === "dialing" || call.state === "ringing_out" || call.state === "active")
        && call.handler.kind === "person",
    ) ?? null
    : status ? openCallOf(status) : localActiveCall
  const transcript = useCallTranscript(client, activeCall)
  const statusRef = useRef<PhoneStatus | null>(status)
  statusRef.current = status
  const statusRevisionRef = useRef(0)
  const historyRevisionRef = useRef(0)
  const historyRef = useRef<readonly CallSnapshot[]>(history)
  historyRef.current = history

  const publishStatus = useCallback((next: PhoneStatus) => {
    statusRevisionRef.current += 1
    setLocalStatus(next)
    if (store && kernelId) store.put(phoneStatusResource, kernelId, undefined, next)
  }, [store, kernelId])

  const publishHistory = useCallback((next: readonly CallSnapshot[]) => {
    historyRevisionRef.current += 1
    setLocalHistory(next)
    if (kernelId) {
      setHistoryLoadedFor(kernelId)
      setHistoryFailedFor(current => current === kernelId ? null : current)
    }
    if (store && kernelId) store.put(phoneHistoryResource, kernelId, undefined, next)
  }, [store, kernelId])

  const refresh = useCallback(async () => {
    if (!client) return
    const targetClient = client
    const seq = ++refreshSeqRef.current
    const before = store?.view(phoneStatusResource, targetClient.kernelId, undefined)
    const revision = statusRevisionRef.current
    setHistoryFailedFor(current => current === targetClient.kernelId ? null : current)
    try {
      const reply = await targetClient.status()
      if (activeClientRef.current !== targetClient || refreshSeqRef.current !== seq) return
      // The subscription or a local action (such as Hang up) can update status while this read is in flight.
      const current = store?.view(phoneStatusResource, targetClient.kernelId, undefined)
      const newer = statusRevisionRef.current !== revision || (current !== before && current?.state === "data")
      const nextStatus = newer ? (current?.state === "data" ? current.data : statusRef.current ?? reply) : reply
      if (!newer) publishStatus(nextStatus)
      setStatusLoaded(true)
      const open = nextStatus.open_calls.find(call => call.state !== "ended") ?? null
      setActiveCall(open)
      if (nextStatus.voice_capable) {
        const historyBefore = store?.view(phoneHistoryResource, targetClient.kernelId, undefined)
        const historyRevision = historyRevisionRef.current
        try {
          const calls = await targetClient.history()
          if (activeClientRef.current !== targetClient || refreshSeqRef.current !== seq) return
          const currentHistory = store?.view(phoneHistoryResource, targetClient.kernelId, undefined)
          const newerHistory = historyRevisionRef.current !== historyRevision || (currentHistory !== historyBefore && currentHistory?.state === "data")
          if (!newerHistory) publishHistory(calls)
        } catch (err) {
          if (activeClientRef.current !== targetClient || refreshSeqRef.current !== seq) return
          const hasHistory = store?.view(phoneHistoryResource, targetClient.kernelId, undefined).state === "data" || historyLoadedRef.current
          if (!hasHistory) setHistoryFailedFor(targetClient.kernelId)
          else reportBackgroundReadError("phone.history", err)
        }
      } else {
        setHistoryLoadedFor(targetClient.kernelId)
        setHistoryFailedFor(current => current === targetClient.kernelId ? null : current)
      }
      setReadError(null)
      setSyncCount(count => count + 1)
    } catch (err) {
      if (activeClientRef.current !== targetClient || refreshSeqRef.current !== seq) return
      setStatusLoaded(true)
      const hasHistory = store?.view(phoneHistoryResource, targetClient.kernelId, undefined).state === "data" || historyLoadedRef.current
      if (!hasHistory) setHistoryFailedFor(targetClient.kernelId)
      setReadError(isBrowserFetchError(err) ? "Couldn’t load Phone right now. Try again." : errorMessage(err))
    }
  }, [client, store, publishStatus, publishHistory])

  // The live panel opens from the shell's calls feed. Only the standalone window needs an initial status and Recents.
  useEffect(() => {
    if (!liveCallId) void refresh()
  }, [refresh, liveCallId])

  useEffect(() => client?.onEvent(event => {
    if (event.kind === "resync") void refresh()
  }), [client, refresh])

  // A call that left the kernel's open calls (ended, missed, declined) is in the call log now: read the log again so
  // Recents and the missed count show it.
  const activeCallId = activeCall?.call_id ?? null
  const shownCallRef = useRef<string | null>(activeCallId)
  useEffect(() => {
    const previous = shownCallRef.current
    shownCallRef.current = activeCallId
    if (!client || !previous || previous === activeCallId) return
    void client.history().then(publishHistory, err => reportBackgroundReadError("phone.history", err))
  }, [client, activeCallId, publishHistory])

  // A call was deleted, here or on another machine: it leaves an open list too.
  const deletedCalls = status ? status.deleted_calls ?? 0 : null
  const deletedCallsRef = useRef<{ readonly client: KernelPhoneClient | null; readonly count: number | null }>({ client, count: deletedCalls })
  useEffect(() => {
    const previous = deletedCallsRef.current
    deletedCallsRef.current = { client, count: deletedCalls }
    if (!client || previous.client !== client || previous.count === null || deletedCalls === null || previous.count === deletedCalls) return
    void client.history().then(publishHistory, err => reportBackgroundReadError("phone.history", err))
  }, [client, deletedCalls, publishHistory])

  const forgetCall = useCallback((callId: string) => {
    publishHistory(historyRef.current.filter(call => call.call_id !== callId))
  }, [publishHistory])

  const refreshStatusOnly = useCallback(async (): Promise<PhoneStatus | null> => {
    if (!client) return null
    const revision = statusRevisionRef.current
    try {
      const reply = await client.status()
      if (statusRevisionRef.current !== revision) return statusRef.current
      publishStatus(reply)
      setActiveCall(reply.open_calls.find(call => call.state !== "ended") ?? null)
      return reply
    } catch {
      return null
    }
  }, [client, publishStatus])

  const clearReadError = useCallback(() => setReadError(null), [])

  const applyOutcome = useCallback((outcome: PhoneActionOutcome): string | null => {
    const { call, lines } = outcome.detail
    const currentStatus = statusRef.current
    const currentHistory = historyRef.current
    if (call.state === "ended") {
      setActiveCall(null)
      publishHistory([call, ...currentHistory.filter(item => item.call_id !== call.call_id)])
      if (currentStatus) {
        publishStatus({
          ...currentStatus,
          open_calls: currentStatus.open_calls.filter(c => c.call_id !== call.call_id),
        })
      }
    } else {
      const open = { ...call, lines }
      setActiveCall(open)
      if (currentStatus) {
        publishStatus({
          ...currentStatus,
          open_calls: [open, ...currentStatus.open_calls.filter(c => c.call_id !== call.call_id)],
        })
      }
    }
    return null
  }, [publishHistory, publishStatus])

  return {
    client,
    status,
    statusLoaded,
    activeCall,
    transcript,
    history,
    historyLoaded,
    historyFailed,
    readError,
    applyOutcome,
    forgetCall,
    resync: refresh,
    refreshStatusOnly,
    clearReadError,
    syncCount,
  }
}

/**
 * Dispatches compact call-banner controls through createKernelPhoneClient over
 * whenKernelReady + Navigator.requestKernel so Mute, Speaker, and Hang up remain actionable
 * during transient reconnects while preserving bounded call_busy retries, PhoneServiceError
 * normalization, and moved-on resync semantics (CLIENT_DATA_PLANE.md 2.8, 3.2, 7.2).
 */
export function useCallBannerActions(
  requestKernel: Navigator["requestKernel"] | undefined,
  kernelsStore: Store<KernelsState> | undefined,
  kernelId: KernelId,
  client: KernelPhoneClient | null,
) {
  const store = useOptionalDataStore()
  const sharedClient = useMemo(() => {
    if (!requestKernel) return null
    return createKernelPhoneClient(kernelId, {
      send: async <T,>(request: KernelRequest): Promise<T> => {
        if (kernelsStore) await whenKernelReady(kernelsStore, kernelId)
        return (await requestKernel(kernelId, request)) as T
      },
    })
  }, [requestKernel, kernelsStore, kernelId])

  const activeClient = sharedClient ?? client

  const setAudioRoute = useCallback(
    (callId: string, muted: boolean, speaker: boolean): Promise<PhoneActionOutcome> => {
      if (!activeClient) return Promise.reject(new Error("The phone is not reachable right now."))
      return activeClient.setAudioRoute(callId, muted, speaker)
    },
    [activeClient],
  )

  const hangup = useCallback(
    async (callId: string): Promise<PhoneActionOutcome | null> => {
      if (!activeClient) return Promise.reject(new Error("The phone is not reachable right now."))
      const wasDisconnected = Boolean(
        kernelsStore && kernelsStore.get().byId[kernelId]?.connectivity.state !== "connected",
      )
      if (wasDisconnected && kernelsStore) {
        // Right as the events link returns from offline, the shared control link may still be
        // finishing its own reconnect handshake; retry transient transport errors (no kernel code)
        // while keeping every retry strictly scoped to this exact callId.
        for (let attempt = 0; attempt < 12; attempt++) {
          await whenKernelReady(kernelsStore, kernelId)
          try {
            const fresh = await activeClient.status()
            if (store) store.put(phoneStatusResource, kernelId, undefined, fresh)
            const stillOpen = fresh.open_calls.some(call => call.call_id === callId && call.state !== "ended")
            if (!stillOpen) return null
            return await activeClient.hangup(callId)
          } catch (err) {
            const hasKernelCode = typeof err === "object" && err !== null && "code" in err && (err as { code?: unknown }).code != null
            if (hasKernelCode || attempt === 11) throw err
            await new Promise(resolve => setTimeout(resolve, 300))
          }
        }
      }
      return activeClient.hangup(callId)
    },
    [activeClient, kernelsStore, kernelId, store],
  )

  const handToAgent = useCallback(
    (callId: string, instruction?: string): Promise<PhoneActionOutcome> => {
      if (!activeClient) return Promise.reject(new Error("The phone is not reachable right now."))
      return activeClient.handToAgent(callId, instruction)
    },
    [activeClient],
  )

  const resyncStatus = useCallback(async (): Promise<PhoneStatus | null> => {
    if (!activeClient) return null
    const nextStatus = await activeClient.status()
    if (store) store.put(phoneStatusResource, kernelId, undefined, nextStatus)
    return nextStatus
  }, [activeClient, store, kernelId])

  return { setAudioRoute, hangup, handToAgent, resyncStatus }
}
