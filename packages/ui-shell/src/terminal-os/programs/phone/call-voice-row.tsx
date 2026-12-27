// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Which voice the person's agent has on calls: a live voice model, or speech to text, the agent and the machine's own voice.
import { memo, useEffect, useMemo, useRef, useState } from "react"
import type { DataStore, KernelId, Navigator } from "@chariox/terminal-domain"
import { callHistoryRequest, readPhoneHistoryResponse } from "@chariox/terminal-domain/phone"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { ChoiceRow } from "../../choice-row.js"
import { useOptionalDataStore } from "../../data/data-context.js"
import { readLiveVoice, saveLiveVoice, type LiveVoiceChoice, type LiveVoiceStatus } from "../../data/live-voice.js"
import { useOptimisticAction } from "../../data/use-action.js"
import { useSpeechStatus } from "../../data/use-speech-status.js"
import { reportUiError } from "../../ui-error.js"

type Mode = LiveVoiceChoice["mode"]
const options: readonly { readonly value: Mode; readonly label: string }[] = [
  { value: "auto", label: "Live" },
  { value: "off", label: "Standard" },
]
const labelOf = (mode: Mode | undefined) => options.find(option => option.value === mode)?.label

interface LiveFailureEntry {
  readonly openCalls: number
  readonly value: string | null
}

interface LiveFailureStoreBucket {
  epoch: number
  byNavigator: WeakMap<object, Map<KernelId, LiveFailureEntry>>
  readonly retireListeners: Set<() => void>
}

// Strictly in-memory cache scoped to DataStore.onRetired (sign-out / principal switch) when present,
// falling back to a per-navigator WeakMap in standalone tests without DataProvider.
const liveFailureStoreBuckets = new WeakMap<DataStore, LiveFailureStoreBucket>()
const standaloneLiveFailureCache = new WeakMap<object, Map<KernelId, LiveFailureEntry>>()

function failureBucketForStore(store: DataStore): LiveFailureStoreBucket {
  let bucket = liveFailureStoreBuckets.get(store)
  if (!bucket) {
    bucket = { epoch: 0, byNavigator: new WeakMap(), retireListeners: new Set() }
    liveFailureStoreBuckets.set(store, bucket)
    store.onRetired(() => {
      bucket!.epoch += 1
      bucket!.byNavigator = new WeakMap()
      for (const onRetire of [...bucket!.retireListeners]) onRetire()
    })
  }
  return bucket
}

function resolveFailureStore(contextStore: DataStore | null, navigator: object): DataStore | null {
  if (contextStore) return contextStore
  const candidate = (navigator as { readonly data?: DataStore }).data
  return candidate && typeof candidate.onRetired === "function" ? candidate : null
}

function readCachedLiveFailure(store: DataStore | null, navigator: object, kernelId: KernelId, openCalls: number): string | null {
  const map = store ? failureBucketForStore(store).byNavigator : standaloneLiveFailureCache
  const cached = map.get(navigator)?.get(kernelId)
  // Only reuse a cached failure while the call count has not changed; a new/ended call (0 -> 1 -> 0) invalidates it.
  return cached && cached.openCalls === openCalls ? cached.value : null
}

function writeCachedLiveFailure(store: DataStore | null, navigator: object, kernelId: KernelId, openCalls: number, value: string | null, expectedEpoch?: number): void {
  if (store && expectedEpoch !== undefined && failureBucketForStore(store).epoch !== expectedEpoch) return
  const map = store ? failureBucketForStore(store).byNavigator : standaloneLiveFailureCache
  let byKernel = map.get(navigator)
  if (!byKernel) {
    byKernel = new Map()
    map.set(navigator, byKernel)
  }
  byKernel.set(kernelId, { openCalls, value })
}

/** Why the live voice did not talk in the last call of the agent, in the machine's words; null when it did or was not tried. */
function useLastLiveFailure(navigator: Pick<Navigator, "requestKernel">, kernelId: KernelId, openCalls: number): string | null {
  const store = resolveFailureStore(useOptionalDataStore(), navigator)
  const activeEpoch = store ? failureBucketForStore(store).epoch : 0
  const [entry, setEntry] = useState<{
    readonly store: DataStore | null
    readonly epoch: number
    readonly navigator: object
    readonly kernelId: KernelId
    readonly openCalls: number
    readonly value: string | null
  }>(() => ({
    store,
    epoch: activeEpoch,
    navigator,
    kernelId,
    openCalls,
    value: readCachedLiveFailure(store, navigator, kernelId, openCalls),
  }))
  useEffect(() => {
    if (!store) return
    const bucket = failureBucketForStore(store)
    const onRetire = () => {
      setEntry({ store, epoch: bucket.epoch, navigator, kernelId, openCalls, value: null })
    }
    bucket.retireListeners.add(onRetire)
    return () => { bucket.retireListeners.delete(onRetire) }
  }, [store, navigator, kernelId, openCalls])
  useEffect(() => {
    let current = true
    const startEpoch = store ? failureBucketForStore(store).epoch : 0
    // Moving to a new openCalls count (e.g. a call starts or ends) clears the prior pre-call failure at once.
    const existing = (store ? failureBucketForStore(store).byNavigator : standaloneLiveFailureCache).get(navigator)?.get(kernelId)
    if (existing && existing.openCalls !== openCalls) {
      writeCachedLiveFailure(store, navigator, kernelId, openCalls, null, startEpoch)
      setEntry({ store, epoch: startEpoch, navigator, kernelId, openCalls, value: null })
    }
    void navigator.requestKernel(kernelId, callHistoryRequest(20)).then(response => {
      if (store && failureBucketForStore(store).epoch !== startEpoch) return
      const last = readPhoneHistoryResponse(response)
        .filter(call => call.handler.kind === "agent" && call.answered_at_ms !== undefined)
        .reduce<{ readonly started_at_ms: number; readonly voice_fallback?: string } | null>((newest, call) => newest && newest.started_at_ms >= call.started_at_ms ? newest : call, null)
      // Other words say what was missing before the call (a key, the open Vault); the row knows that for now.
      const reason = last?.voice_fallback
      const resolved = reason?.startsWith("Live voice ") ? reason : null
      writeCachedLiveFailure(store, navigator, kernelId, openCalls, resolved, startEpoch)
      if (current) {
        setEntry(previous => (
          previous.store === store
          && previous.epoch === startEpoch
          && previous.navigator === navigator
          && previous.kernelId === kernelId
          && previous.openCalls === openCalls
          && previous.value === resolved
            ? previous
            : { store, epoch: startEpoch, navigator, kernelId, openCalls, value: resolved }
        ))
      }
    }).catch((error: unknown) => {
      if (current && (!store || failureBucketForStore(store).epoch === startEpoch)) reportUiError("call.history", error)
    })
    return () => { current = false }
  }, [store, navigator, kernelId, openCalls])
  return entry.store === store
    && entry.epoch === activeEpoch
    && entry.navigator === navigator
    && entry.kernelId === kernelId
    && entry.openCalls === openCalls
    ? entry.value
    : readCachedLiveFailure(store, navigator, kernelId, openCalls)
}

export const CallVoiceRow = memo(function CallVoiceRow({ navigator, kernelId, machineName, openVault, openCalls }: {
  readonly navigator: Pick<Navigator, "requestKernel">
  readonly kernelId: KernelId
  readonly machineName?: string | null | undefined
  readonly openVault?: (() => void) | undefined
  readonly openCalls: number
}) {
  const source = useMemo(() => ({ status: (id: KernelId) => readLiveVoice(navigator, id) }), [navigator])
  const { status, setStatus, captureEpoch, pause, refresh } = useSpeechStatus<LiveVoiceStatus & { readonly model?: never }>(source, kernelId, "voice.status", navigator)
  const failure = useLastLiveFailure(navigator, kernelId, openCalls)
  const [predicted, setPredicted] = useState<Mode | null>(null)
  const alive = useRef(true)
  useEffect(() => { alive.current = true; return () => { alive.current = false } }, [])
  const saved = useRef(status)
  saved.current = status
  const choose = useOptimisticAction<[LiveVoiceChoice], { readonly kept: LiveVoiceChoice; readonly epoch: number }>("voice.setup", {
    apply: next => {
      pause()
      setPredicted(next.mode)
      return () => { if (alive.current) { setPredicted(null); refresh() } }
    },
    send: async next => {
      const epoch = captureEpoch()
      return { kept: await saveLiveVoice(navigator, kernelId, next), epoch }
    },
    onConfirmed: ({ kept, epoch }) => {
      setStatus(previous => previous && { ...previous, choice: kept }, epoch)
      if (!alive.current) return
      setPredicted(null)
      refresh()
    },
    failureMessage: "Couldn’t change the agent’s voice in calls",
    failureDetails: () => ({ machineName, revertedTo: labelOf(saved.current?.choice?.mode) }),
  })
  const choice = status?.choice
  if (!status || !choice) return null
  const mode = predicted ?? choice.mode
  const locked = status.key === "locked", missing = status.key === "missing"
  const lastCall = status.key === "saved" ? failure : null
  const note = locked ? "Vault locked" : missing ? "no API key" : lastCall?.includes("no API credit") ? "no credit" : undefined
  return <>
    <ChoiceRow
      label="Agent voice in calls"
      value={mode}
      note={mode === "auto" ? note : undefined}
      disabled={false}
      options={options}
      change={next => { if (next !== mode) void choose.run({ ...choice, mode: next as Mode }) }}
    />
    <p className="call-agent-settings-note" data-call-agent-voice-scope>Also used when you talk with an agent.</p>
    {mode === "off" ? null : locked ? <>
      <p className="call-agent-settings-note" data-call-agent-voice-note>Standard is used until the Vault is unlocked.</p>
      {openVault ? <button type="button" className="button-secondary" data-action="unlock-call-voice-vault" onClick={openVault}>{runtimeCardCopy.vault_unlock.phone_unlock}</button> : null}
    </> : missing ? <p className="call-agent-settings-note" data-call-agent-voice-note>Standard is used until your {status.service} API key is saved.</p>
      : lastCall ? <p className="call-agent-settings-note" data-call-agent-voice-note>Last call: {lastCall}</p> : null}
  </>
})
